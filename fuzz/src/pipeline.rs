//! The body of the fuzz target of pipeline JSON (QR-8, EN-4 to EN-8, EN-50):
//! a document read from arbitrary bytes, and what a caller does with it.
//!
//! The property is that nothing panics, hangs or allocates out of
//! proportion to the input, and that what the reader gives holds together: a
//! pipeline has one reader, before the stages that need points, and every
//! stage an identifier; a refusal and a warning are one short line;
//! and what is read of a stage is what `serde_json` reads there with a tree
//! of the whole text, which the reader does without: every value of the
//! options, the catalog and the stages, but for the queries of a reader
//! beyond the eighth. What a refusal or a warning is about is not checked.
//!
//! Each call has a budget of memory in proportion to the input
//! (`budget.rs`), which the meter that the caller gives counts.
//!
//! This file is the body of the target `pipeline_read` of the fuzz package,
//! and it is compiled into the tests of `lasrust-engine` on stable as well
//! (`crates/lasrust-engine/tests/pipeline/hostile.rs`). It uses nothing but the
//! public interface of `lasrust-engine`, `budget.rs`, and `serde_json`.

use std::collections::HashSet;
use std::fmt::{Display, Write as _};

use lasrust_algo::focal::Function;
use lasrust_algo::pit_fill::Parameters;
use lasrust_core::cloud::GpsTimeType;
use lasrust_engine::pipeline::{
    self, ConnectKey, Document, Extreme, Operation, Operator, Options, PixelMethod, Query, Stage,
    StopCondition, Windows,
};
use lasrust_io::Location;
use serde_json::Value;

use super::budget::{Budget, Meter};

/// Of reading a document. `fuzz/seeds.py` keeps the inputs that cost the most
/// (docs/spec.md, appendix C).
const READ: Budget = Budget::new(32);

/// Of printing what was read, an error or the warnings, which are bounded.
const PRINT: Budget = Budget::new(4).with_fixed(16 << 10);

/// The documents of the corpus that are refused (`tests/corpus`), for the
/// tests that go through it.
pub const REFUSED: &[&str] = &[
    "filter_text_after_number",
    "load_matrix_check",
    "processing_independent_files_query",
    "reader_flag_on_stage",
    "reader_head_on_stage",
    "summarise_metrics_name_tail",
];

/// The cases of the stages that are not here yet, by the stages that they wait for and
/// the packages of `docs/plan.md` that bring them. Reading one says that a stage is
/// planned; a package that adds a stage takes its cases out.
pub const WAITING: &[(&str, &[&str])] = &[];

/// Whether reading this case of the corpus gives an error.
pub fn refused(case: &str) -> bool {
    REFUSED.contains(&case) || waits(case)
}

/// Whether this case waits for a later package.
pub fn waits(case: &str) -> bool {
    WAITING.iter().any(|(_, cases)| cases.contains(&case))
}

/// The most warnings a document gives, whatever it holds.
const WARNINGS: usize = 5;

/// The most characters of a message, those of its escapes included (EN-8).
pub const MESSAGE: usize = 400;

/// Reads `data` as the document of a pipeline, and does what a caller does
/// with it. Returns whether it was read.
pub fn read(data: &[u8], meter: Meter) -> bool {
    let read = READ.run(meter, "reading a pipeline", data.len(), || {
        pipeline::read(data)
    });
    match read {
        Ok(document) => {
            walk(&document, data.len(), meter);
            compare(&document, data);
            true
        }
        Err(error) => {
            PRINT.run(meter, "printing the error", 0, || check_message(&error));
            false
        }
    }
}

/// Whether a character acts on a terminal: it ends a line, or changes the
/// direction of the text.
fn acts(c: char) -> bool {
    let bidi =
        matches!(c, '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    bidi || c.is_control() || c == '\u{61c}'
}

/// A message is one line of [`MESSAGE`] characters at most, whatever the input.
fn check_message(message: &dyn Display) {
    let text = message.to_string();
    assert!(
        !text.is_empty() && text.chars().count() <= MESSAGE && !text.contains(acts),
        "a message that quotes the input: {text:?}"
    );
}

/// Takes what is printed and keeps nothing.
struct Discard;

impl std::fmt::Write for Discard {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        std::hint::black_box(s);
        Ok(())
    }
}

/// What holds of every pipeline.
fn walk(document: &Document, size: usize, meter: Meter) {
    PRINT.run(meter, "printing", size, || {
        let _ = write!(Discard, "{document:?}");
    });
    let warnings = &document.warnings;
    assert!(warnings.len() <= WARNINGS, "{} warnings", warnings.len());
    warnings.iter().for_each(|w| check_message(w));

    let pipeline = &document.pipeline;
    let mut has_reader = false;
    for stage in pipeline.stages() {
        let is_reader = matches!(stage.operation(), Operation::Reader(_));
        assert!(!(is_reader && has_reader), "two readers");
        has_reader |= is_reader;
        assert!(has_reader || !stage.operation().needs_points());
        assert!(stage.uid().is_some(), "no uid");
        assert!(stage.filter().texts().iter().all(|text| !text.is_empty()));
    }
    assert!(has_reader, "no reader");
    let catalog = pipeline.catalog();
    assert!(!catalog.files.is_empty());
    assert!(catalog.buffer >= 0.0 && catalog.chunk >= 0.0);
    assert!(!catalog.independent_files || (catalog.buffer == 0.0 && catalog.chunk == 0.0));
}

/// What was read, against the tree that `serde_json` makes. It reads less than
/// the reader accepts: values nested deeper than 128, and texts whose values
/// that are not asked for are out of range.
fn compare(document: &Document, data: &[u8]) {
    let text = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let Ok(tree) = serde_json::from_slice::<Value>(text) else {
        return;
    };
    let elements = tree["pipeline"].as_array().expect("an array of stages");
    let processing = &tree["processing"];
    let has_catalog = elements[0]["algoname"] == "build_catalog";
    let (declared, stages) = elements.split_at(usize::from(has_catalog));
    let declared = declared.first().unwrap_or(processing);

    let pipeline = &document.pipeline;
    let catalog = pipeline.catalog();
    let files = list(&declared["files"]).into_iter();
    let files = files.map(|f| Location::parse(f.as_str().expect("a file")).expect("a location"));
    assert!(catalog.files.iter().cloned().eq(files), "the files");
    let noprocess = declared["noprocess"].as_array().filter(|_| has_catalog);
    let noprocess = noprocess.map(|n| n.iter().map(|b| b.as_bool().expect("a boolean")).collect());
    assert_eq!(catalog.noprocess, noprocess);
    check_options(pipeline.options(), processing);
    assert_eq!(catalog.buffer, declared["buffer"].as_f64().unwrap_or(0.0));
    let chunk = declared["chunk"].as_f64().filter(|_| has_catalog);
    assert_eq!(catalog.chunk, chunk.unwrap_or(0.0));
    let independent = processing["independent_files"]
        .as_bool()
        .or(declared["independent_files"].as_bool());
    assert_eq!(catalog.independent_files, independent.unwrap_or(false));

    assert_eq!(
        pipeline.stages().len(),
        stages.len(),
        "the number of stages"
    );
    let given: HashSet<&str> = stages.iter().filter_map(|s| s["uid"].as_str()).collect();
    let first = elements.len() - stages.len() + 1;
    for (i, (stage, element)) in pipeline.stages().iter().zip(stages).enumerate() {
        check(stage, element);
        if element["uid"].is_null() {
            let uid = stage.uid().expect("a uid");
            let place = uid.trim_end_matches('_').strip_prefix("stage-");
            assert_eq!(place, Some((first + i).to_string().as_str()), "{uid}");
            assert!(!given.contains(uid), "{uid} was given to a stage");
        }
    }
}

/// The options, against the `processing` they were read from.
fn check_options(options: &Options, processing: &Value) {
    let ncores = list(&processing["ncores"]);
    let core = |at: usize| {
        ncores
            .get(at)
            .map_or(1.0, |n| n.as_f64().expect("a number"))
    };
    let expected = match processing["strategy"].as_str() {
        Some("sequential") => 1.0,
        Some("nested") => core(0) * core(1).max(1.0),
        _ => core(0),
    };
    let found = options.ncores.map_or(0, |n| n.get());
    // The product of two large numbers is cut.
    assert_eq!(found as f64, expected.min(usize::MAX as f64), "ncores");
    let boolean = |key: &str, default| processing[key].as_bool().unwrap_or(default);
    assert_eq!(options.progress, boolean("progress", true));
    assert_eq!(options.verbose, boolean("verbose", false));
    for (key, found) in [
        ("progress_file", &options.progress_file),
        ("log_file", &options.log_file),
        ("profile_file", &options.profile_file),
    ] {
        let expected = processing[key].as_str().filter(|name| !name.is_empty());
        let found = found.as_ref().map(|f| f.to_str().expect("UTF-8"));
        assert_eq!(found, expected, "{key}");
    }
}

/// The elements of a list, or the value alone (EN-50).
fn list(value: &Value) -> Vec<&Value> {
    match value {
        Value::Null => Vec::new(),
        Value::Array(elements) => elements.iter().collect(),
        one => vec![one],
    }
}

fn check(stage: &Stage, element: &Value) {
    let text = |key: &str| element[key].as_str().unwrap_or_default();
    let number = |key: &str, default: f64| element[key].as_f64().unwrap_or(default);
    let boolean = |key: &str| element[key].as_bool().unwrap_or(false);
    let texts = |key: &str| -> Vec<&str> {
        let texts = list(&element[key]).into_iter();
        texts.map(|t| t.as_str().expect("a string")).collect()
    };
    if let Some(uid) = element["uid"].as_str() {
        assert_eq!(stage.uid(), Some(uid));
    }
    assert_eq!(stage.output().unwrap_or_default(), text("output"));
    let mut filter = texts("filter");
    filter.retain(|text| !text.is_empty());
    assert_eq!(stage.filter().texts(), filter);

    let name = text("algoname");
    let expected = match name {
        "reader_las" => "reader",
        "remove_attribute" | "keep_attributes" => "remove_attributes",
        other => other,
    };
    assert_eq!(stage.operation().algoname(), expected);
    let takes_none = matches!(
        stage.operation(),
        Operation::Info
            | Operation::AddAttribute(_)
            | Operation::RemoveAttributes(_)
            | Operation::KeepAttributes(_)
            | Operation::AddRgb
            | Operation::RemoveRgb
            | Operation::SetCrs { .. }
            | Operation::StopIf(_)
            | Operation::Nothing { .. }
            | Operation::Sort { .. }
            | Operation::WriteLax { .. }
            | Operation::LoadRaster { .. }
            | Operation::WriteCog { .. }
            | Operation::LoadMatrix { .. }
            | Operation::RasterizeTriangulation { .. }
            | Operation::Focal { .. }
            | Operation::PitFill { .. }
            | Operation::TransformWith { .. }
            | Operation::Hulls
            | Operation::RegionGrowing { .. }
            | Operation::RandomWalker { .. }
            | Operation::Callback { .. }
    );
    if matches!(
        stage.operation(),
        Operation::RasterizeTriangulation { .. }
            | Operation::TransformWith { .. }
            | Operation::Focal { .. }
            | Operation::PitFill { .. }
            | Operation::NeighborhoodMetrics { .. }
            | Operation::WriteCog { .. }
    ) {
        assert_eq!(stage.connect(), Some(text("connect")));
    } else if matches!(
        stage.operation(),
        Operation::RegionGrowing { .. } | Operation::RandomWalker { .. }
    ) {
        assert_eq!(stage.names(ConnectKey::Connect1), Some(text("connect1")));
        assert_eq!(stage.names(ConnectKey::Connect2), Some(text("connect2")));
    } else if matches!(
        stage.operation(),
        Operation::LocalMaximum { .. } | Operation::Hulls
    ) {
        let named = element["connect"].as_str().filter(|uid| !uid.is_empty());
        assert_eq!(stage.connect(), named);
    } else {
        assert_eq!(stage.connect(), None);
    }
    assert!(filter.is_empty() || !takes_none, "a filter without effect");
    // The parsers have targets of their own: here, that each got its texts.
    let parsed = stage.filter();
    assert_eq!(parsed.of_reader().is_some(), name.starts_with("reader"));
    let conditions = match (parsed.of_reader(), parsed.of_stage()) {
        (Some(reader), None) => reader.texts().len(),
        (None, Some(stage)) => stage.conditions().len(),
        _ => panic!("a filter of two kinds"),
    };
    let joined = parsed.of_reader().is_some();
    // Flags of one text are several, and `-keep_class 1` twice is one.
    assert!(joined || conditions == filter.len(), "a condition lost");
    let metrics = match stage.operation() {
        Operation::Summarise { metrics, .. } => Some(metrics),
        Operation::Rasterize { method, .. } => Some(method),
        Operation::NeighborhoodMetrics { metrics, .. } => Some(metrics),
        _ => None,
    };
    if let Some(metrics) = metrics {
        assert_eq!(metrics.set().metrics().len(), metrics.names().len());
    }
    match stage.operation() {
        Operation::Reader(queries) => {
            let circles = list(&element["xcenter"]).len();
            let rectangles = list(&element["xmin"]).len();
            if let Some(area) = queries.area() {
                assert_eq!(circles, 0, "an area with circles");
                assert!(!area.boxes().is_empty() || rectangles > 0);
                if rectangles == 0 {
                    // Those of its polygons.
                    assert_eq!(queries.len(), area.boxes().len());
                    return;
                }
            }
            assert_eq!(queries.len(), circles + rectangles, "queries");
            for (i, query) in queries.iter().enumerate() {
                let at = |key: &str, i: usize| list(&element[key])[i].as_f64();
                // A pass over the list each time: the first ones will do.
                if i >= 8 {
                    break;
                }
                let (found, expected) = match query {
                    Query::Circle { x, y, radius } => (
                        [*x, *y, *radius, 0.0],
                        ["xcenter", "ycenter", "radius"].map(|k| at(k, i)),
                    ),
                    Query::Rectangle(b) => {
                        assert!(i >= circles, "circles come first");
                        assert_eq!(Some(b.ymax()), at("ymax", i - circles));
                        (
                            [b.xmin(), b.ymin(), b.xmax(), 0.0],
                            ["xmin", "ymin", "xmax"].map(|k| at(k, i - circles)),
                        )
                    }
                };
                assert_eq!(found[..3], expected.map(|v| v.expect("a number")));
            }
        }
        Operation::Summarise {
            zwbin,
            iwbin,
            metrics,
        } => {
            assert_eq!(*zwbin, number("zwbin", 2.0));
            assert_eq!(*iwbin, number("iwbin", 50.0));
            assert_eq!(metrics.names(), texts("metrics"));
        }
        Operation::EditAttribute { attribute, value } => {
            assert_eq!(attribute, text("attribute"));
            assert_eq!(*value, number("value", 0.0));
        }
        Operation::AddAttribute(attribute) => {
            assert_eq!(attribute.name(), text("name"));
            assert_eq!(attribute.description(), text("description"));
            let storage = match text("data_type") {
                "uchar" => "u8",
                "char" => "i8",
                "ushort" => "u16",
                "short" => "i16",
                "uint" => "u32",
                "int" => "i32",
                "uint64" => "u64",
                "int64" => "i64",
                "float" => "f32",
                "double" => "f64",
                other => panic!("a type {other:?}"),
            };
            assert_eq!(attribute.storage().to_string(), storage);
            assert_eq!(attribute.scaling().scale(), number("scale", 1.0));
            assert_eq!(attribute.scaling().offset(), number("offset", 0.0));
        }
        Operation::RemoveAttributes(names) => {
            let one = texts("name");
            assert_eq!(*names, if one.is_empty() { texts("names") } else { one });
        }
        Operation::KeepAttributes(names) => assert_eq!(*names, texts("keep")),
        Operation::SetCrs { epsg, wkt } => {
            assert_eq!(f64::from(epsg.unwrap_or(0)), number("epsg", 0.0));
            assert_eq!(wkt.as_deref().unwrap_or_default(), text("wkt"));
        }
        Operation::StopIf(StopCondition::OutsideBox(b)) => {
            assert_eq!(text("condition"), "outside_bbox");
            let expected = ["xmin", "ymin", "xmax", "ymax"].map(|k| element[k].as_f64());
            assert_eq!([b.xmin(), b.ymin(), b.xmax(), b.ymax()].map(Some), expected);
        }
        Operation::StopIf(StopCondition::ChunkIdBelow(index)) => {
            assert_eq!(text("condition"), "chunk_id_below");
            assert_eq!(Some(f64::from(*index)), element["index"].as_f64());
        }
        Operation::Nothing {
            read,
            stream,
            r#loop,
        } => {
            let expected = ["read", "stream", "loop"].map(boolean);
            assert_eq!([*read, *stream, *r#loop], expected);
        }
        Operation::NeighborhoodMetrics { k, r, metrics } => {
            assert_eq!(*k as f64, number("k", 0.0));
            assert_eq!(*r, number("r", 0.0));
            assert!(*k > 0 || *r > 0.0);
            assert_eq!(metrics.names(), texts("metrics"));
            assert!(!metrics.is_empty());
        }
        Operation::LocalMaximum {
            tops,
            attribute,
            record,
            store_in,
        } => {
            let table: Vec<f64> = list(&element["ws_lut"])
                .iter()
                .map(|window| window.as_f64().expect("a number"))
                .collect();
            let windows = match table.is_empty() {
                true => Windows::fixed(number("ws", 0.0)),
                false => {
                    Windows::table(number("ws_lut_min", 0.0), number("ws_lut_step", 0.5), table)
                }
            };
            assert_eq!(Ok(&tops.windows), windows.as_ref());
            assert_eq!(tops.min_height, number("min_height", 2.0));
            let expected = element["use_attribute"].as_str().unwrap_or("Z");
            assert_eq!(attribute, expected);
            assert_eq!(*record, boolean("record_attributes"));
            assert_eq!(
                store_in.as_deref().unwrap_or_default(),
                text("store_in_attribute")
            );
            let of_cells = attribute == "Z" && !record && store_in.is_none();
            assert!(stage.connect().is_none() || (of_cells && filter.is_empty()));
        }
        Operation::RandomWalker { parameters } => {
            assert_eq!(parameters.th_tree, number("th_tree", 2.0));
            assert_eq!(parameters.th_cr, number("th_cr", 0.55));
            assert_eq!(parameters.max_cr, number("max_cr", 20.0));
            assert_eq!(parameters.beta, number("beta", 1.0));
            assert!(parameters.max_cr > 0.0 && parameters.beta >= 0.0);
        }
        Operation::Multichm { res, parameters } => {
            assert_eq!(*res, number("res", 1.0));
            assert_eq!(parameters.min_height, number("min_height", 2.0));
            assert_eq!(parameters.layer_thickness, number("layer_thickness", 0.5));
            assert_eq!(parameters.dist_2d, number("dist_2d", 3.0));
            assert_eq!(parameters.dist_3d, number("dist_3d", 5.0));
            assert_eq!(parameters.use_max, boolean("use_max"));
            let depth = &parameters.depth;
            assert_eq!(depth.depth_max, number("depth_max", 0.0));
            assert_eq!(depth.near_2d, number("near_2d", 0.0));
            assert_eq!(depth.zmin, number("zmin", 0.0));
            assert_eq!(depth.zmin_surface, number("zmin_surface", 0.0));
            assert_eq!(depth.lit_union, boolean("lit_union"));
            assert_eq!(depth.cover_min, number("cover_min", -1.0));
            assert_eq!(depth.report_top, text("report") == "zrep");
            assert!(parameters.reach().is_finite());
        }
        Operation::Callback { drop_buffer, .. } => {
            assert_eq!(*drop_buffer, boolean("drop_buffer"));
        }
        Operation::KeepLatest {
            res,
            window,
            use_attribute,
        } => {
            assert_eq!(*res, number("res", 0.0));
            assert_eq!(*window, number("window", 3600.0));
            let expected = element["use_attribute"].as_str().unwrap_or("gpstime");
            assert_eq!(use_attribute, expected);
        }
        Operation::RegionGrowing {
            th_tree,
            th_seed,
            th_cr,
            max_cr,
        } => {
            assert_eq!(*th_tree, number("th_tree", 2.0));
            assert_eq!(*th_seed, number("th_seed", 0.45));
            assert_eq!(*th_cr, number("th_cr", 0.55));
            assert_eq!(*max_cr, number("max_cr", 20.0));
        }
        Operation::RasterizeTriangulation { res } => {
            assert_eq!(*res, number("res", 0.0));
            assert!(stage.connect().is_some());
        }
        Operation::Rasterize {
            res,
            window,
            method,
            default_value,
        } => {
            assert_eq!(*res, number("res", 0.0));
            assert_eq!(*window, number("window", *res));
            assert_eq!(method.names(), texts("method"));
            let expected = element["default_value"].as_f64().map(|v| v as f32);
            assert_eq!(*default_value, expected);
        }
        Operation::Spikefree {
            res,
            freeze_distance,
            height_buffer,
        } => {
            assert_eq!(*res, number("res", 1.0));
            assert_eq!(*freeze_distance, number("freeze_distance", 0.5));
            assert_eq!(*height_buffer, number("height_buffer", 0.5));
        }
        Operation::Focal { size, function } => {
            assert_eq!(Some(*size), element["size"].as_f64());
            let name = element["fun"].as_str().unwrap_or("mean");
            assert_eq!(Some(*function), Function::from_name(name));
        }
        Operation::PitFill { parameters } => {
            let cells = |key, default| number(key, default) as u32;
            let expected = Parameters::new(
                cells("lap_size", 3.0),
                number("thr_lap", 0.1) as f32,
                number("thr_spk", -0.1) as f32,
                cells("med_size", 3.0),
                cells("dil_radius", 0.0),
            );
            assert_eq!(Ok(*parameters), expected);
        }
        Operation::WriteLas {
            keep_buffer,
            version,
            pdrf,
            gps_time_type,
            copc,
        } => {
            assert_eq!(*keep_buffer, boolean("keep_buffer"));
            let expected = match element["gps_time_type"].as_str() {
                None => None,
                Some("week") => Some(GpsTimeType::Week),
                Some("adjusted") => Some(GpsTimeType::AdjustedStandard),
                Some(other) => panic!("no encoding: {other:?}"),
            };
            assert_eq!(*gps_time_type, expected);
            let output = element["output"].as_str().unwrap_or_default();
            let is_copc = output.to_ascii_lowercase().ends_with(".copc.laz");
            assert_eq!(copc.is_some(), is_copc);
            if let Some(copc) = copc {
                // -1 is no value.
                let whole = |key: &str, default: Option<u32>| match element[key].as_f64() {
                    None => default,
                    Some(v) => Some(v).filter(|v| *v != -1.0).map(|v| v as u32),
                };
                let octree = copc.octree;
                assert_eq!(Some(octree.density), whole("density", Some(128)));
                assert_eq!(octree.max_depth, whole("max_depth", None));
                assert_eq!(octree.max_extra_depth, whole("max_extra_depth", Some(1)));
                let most = whole("max_points_per_chunk", None).unwrap_or(100_000);
                assert_eq!(octree.max_points, most);
                assert!(octree.max_depth.is_none_or(|depth| depth <= 16));
                assert!(*version != Some(3) && most >= 100);
            }
            for (key, found) in [("version", version), ("pdrf", pdrf)] {
                assert_eq!(found.map(f64::from), element[key].as_f64(), "{key}");
            }
        }
        Operation::Triangulate {
            max_edge,
            attribute,
        } => {
            assert_eq!(Some(*max_edge), element["max_edge"].as_f64());
            assert_eq!(attribute, text("use_attribute"));
        }
        Operation::SamplingVoxel { res, shuffle_size } => {
            assert_eq!(*res, number("res", 0.0));
            assert_eq!(f64::from(*shuffle_size), number("shuffle_size", 1e4));
        }
        Operation::SamplingPixel {
            res,
            method,
            use_attribute,
            shuffle_size,
        } => {
            assert_eq!(*res, number("res", 0.0));
            let expected = match element["method"].as_str() {
                None | Some("random") => PixelMethod::Random,
                Some("min") => PixelMethod::Min,
                Some("max") => PixelMethod::Max,
                Some(other) => panic!("a method {other:?}"),
            };
            assert_eq!(*method, expected);
            assert_eq!(
                use_attribute,
                element["use_attribute"].as_str().unwrap_or("Z")
            );
            assert_eq!(f64::from(*shuffle_size), number("shuffle_size", 1e4));
        }
        Operation::SamplingPoisson {
            distance,
            shuffle_size,
        } => {
            assert_eq!(*distance, number("distance", 0.0));
            assert_eq!(f64::from(*shuffle_size), number("shuffle_size", 1e4));
        }
        Operation::FilterGrid { res, operator } => {
            assert_eq!(*res, number("res", 0.0));
            let lowest = text("operator") == "min";
            assert_eq!(*operator == Extreme::Lowest, lowest);
        }
        Operation::ClassifyWithIvf { res, n, class } => {
            let all = number("res", 5.0);
            assert_eq!(*res, ["res_x", "res_y", "res_z"].map(|k| number(k, all)));
            assert_eq!(f64::from(*n), number("n", 6.0));
            assert_eq!(f64::from(*class), number("class", 18.0));
        }
        Operation::WriteLax {
            embedded,
            overwrite,
        } => {
            assert_eq!(
                [*embedded, *overwrite],
                ["embedded", "overwrite"].map(boolean)
            );
        }
        Operation::Sort { spatial } => {
            assert_eq!(*spatial, element["spatial"].as_bool().unwrap_or(true));
        }
        Operation::LoadRaster { file, band } => {
            assert_eq!(*file, Location::parse(text("file")).expect("a location"));
            assert_eq!(f64::from(*band), number("band", 1.0));
        }
        Operation::WriteCog { resampling } => {
            let expected = element["resampling"].as_str().unwrap_or("bilinear");
            assert!(resampling.name().eq_ignore_ascii_case(expected));
        }
        Operation::ClassifyWithCsf { parameters, class } => {
            let expected = [
                ("class_threshold", 0.5),
                ("cloth_resolution", 0.5),
                ("time_step", 0.65),
            ];
            let expected = expected.map(|(key, default)| number(key, default) as f32);
            let found = [
                parameters.class_threshold,
                parameters.cloth_resolution,
                parameters.time_step,
            ];
            assert_eq!(found, expected);
            assert!(found[0] >= 0.0 && found[1] > 0.0 && found[2] > 0.0);
            for (key, default, found) in [
                ("rigidness", 1.0, parameters.rigidness),
                ("iterations", 500.0, parameters.iterations),
                ("class", 2.0, u32::from(*class)),
            ] {
                assert_eq!(f64::from(found), number(key, default), "{key}");
            }
            assert_eq!(parameters.slope_smooth, boolean("slope_smooth"));
        }
        Operation::ClassifyWithSor { k, m, class } => {
            assert_eq!(*k as f64, number("k", 10.0));
            assert_eq!(*m, number("m", 3.0));
            assert_eq!(f64::from(*class), number("class", 18.0));
        }
        Operation::ClassifyWithIpf { radius, n, class } => {
            assert_eq!(*radius, number("radius", 1.0));
            assert_eq!(*n as f64, number("n", 0.0));
            assert_eq!(f64::from(*class), number("class", 18.0));
        }
        Operation::Svd {
            k,
            r,
            features,
            always_up,
        } => {
            assert_eq!(*k as f64, number("k", 0.0));
            assert_eq!(*r, number("r", 0.0));
            assert!(*k > 0 || *r > 0.0);
            let letters = text("features");
            let has = |letter| letters.contains([letter, '*']);
            for (letter, first, count) in [
                ('C', "coeff00", 9),
                ('E', "lambda1", 3),
                ('a', "anisotropy", 1),
                ('p', "planarity", 1),
                ('s', "sphericity", 1),
                ('l', "linearity", 1),
                ('o', "omnivariance", 1),
                ('c', "curvature", 1),
                ('e', "eigensum", 1),
                ('i', "inclination", 1),
                ('n', "normalX", 3),
            ] {
                let of = &first[..first.len() - usize::from(count > 1)];
                let of = if letter == 'C' { "coeff" } else { of };
                let found = features.names().filter(|name| name.starts_with(of)).count();
                assert_eq!(found, if has(letter) { count } else { 0 }, "{first}");
            }
            assert_eq!(*always_up, boolean("always_up"));
        }
        Operation::LoadMatrix { matrix, check } => {
            let rows = matrix.rows();
            let numbers = list(&element["matrix"]).into_iter();
            let numbers: Vec<_> = numbers.map(|v| v.as_f64().expect("a number")).collect();
            assert_eq!(rows.as_flattened(), numbers);
            assert_eq!(*check, element["check"].as_bool().unwrap_or(true));
        }
        Operation::TransformWith {
            operator,
            bilinear,
            store_in,
        } => {
            let expected = match element["operator"].as_str() {
                None | Some("-") => Operator::Subtract,
                Some("+") => Operator::Add,
                Some("=") => Operator::Set,
                Some(other) => panic!("no operator: {other:?}"),
            };
            assert_eq!(*operator, expected);
            assert_eq!(*bilinear, element["bilinear"].as_bool().unwrap_or(true));
            assert_eq!(
                store_in.as_deref().unwrap_or_default(),
                text("store_in_attribute")
            );
        }
        Operation::ClassifyWithPtd {
            parameters,
            ring,
            class,
        } => {
            let single = |key, default| f64::from(number(key, default) as f32);
            assert_eq!(parameters.distance, single("distance", 1.0));
            assert_eq!(parameters.angle, single("angle", 30.0));
            assert_eq!(parameters.res, single("res", 50.0));
            assert_eq!(parameters.spacing, single("spacing", 0.25));
            assert_eq!(f64::from(parameters.max_iter), number("max_iter", 50.0));
            let expected = element["buffer_size"].as_f64();
            assert_eq!(*ring, expected.map(|v| f64::from(v as f32)));
            assert_eq!(f64::from(*class), number("class", 2.0));
        }
        Operation::Info
        | Operation::DeletePoints
        | Operation::AddRgb
        | Operation::RemoveRgb
        | Operation::Hulls => {}
        other => panic!("an operation that is not compared: {other:?}"),
    }
}
