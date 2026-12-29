//! The forms of a document that lasR's builders do not write, and the
//! documents that are refused (EN-1, EN-2, EN-4 to EN-8, EN-50).

use std::num::NonZeroUsize;

use lasrust_core::cloud::GpsTimeType;
use lasrust_engine::pipeline::{self, CopcOptions, Operation, Pipeline, Stage};
use lasrust_io::Location;
use serde_json::{Value, json};

use super::{document, read, refusal, warnings};

fn pipeline(document: &Value) -> Pipeline {
    read(document)
        .unwrap_or_else(|e| panic!("{e}: {document}"))
        .pipeline
}

/// A document whose stages are a reader and this one.
fn after_reader(stage: Value) -> Value {
    document(json!([{"algoname": "reader"}, stage]))
}

/// A document of a `build_catalog` with these keys, and of these options.
fn cataloged(keys: &Value, processing: Value) -> Value {
    let mut catalog = json!({"algoname": "build_catalog", "files": ["a.las"]});
    let keys = keys.as_object().unwrap().clone();
    catalog.as_object_mut().unwrap().extend(keys);
    json!({"processing": processing, "pipeline": [catalog, {"algoname": "reader"}]})
}

#[test]
fn texts_that_hold_no_pipeline() {
    let good = document(json!([{"algoname": "reader"}])).to_string();
    for (text, expected) in [
        (
            "",
            "it is not JSON: EOF while parsing a value at line 1 column 0",
        ),
        ("{\"a\":", "it is not JSON: EOF"),
        ("[]", "it is not a JSON object"),
        ("7", "it is not a JSON object"),
        ("{}", "it has no `pipeline`, an array of stages"),
        (
            "{\"pipeline\":null}",
            "it has no `pipeline`, an array of stages",
        ),
        (
            "{\"pipeline\":{}}",
            "it has no `pipeline`, an array of stages",
        ),
        (
            "{\"processing\":[],\"pipeline\":[]}",
            "its `processing` is not an object",
        ),
        ("{\"drawflow\":{}}", "Drawflow documents are not supported"),
        ("{\"pipeline\":[1]}", "stage 1 is not an object"),
        ("{\"pipeline\":[{}]}", "stage 1 has no `algoname`"),
        (
            "{\"pipeline\":[{\"algoname\":1}]}",
            "stage 1 is not readable: `algoname` must be a string",
        ),
        // lasR passes over what follows the document (V140).
        (&format!("{good} x"), "it is not JSON: trailing characters"),
    ] {
        let message = pipeline::read(text.as_bytes()).expect_err(text).to_string();
        let expected = format!("cannot read the pipeline: {expected}");
        assert!(message.starts_with(&expected), "{message}, not {expected}");
    }
    let message = pipeline::read(b"{\"\xff\":1}").unwrap_err().to_string();
    assert!(
        message.ends_with("it is not UTF-8 text at byte 2"),
        "{message}"
    );
    // A byte-order mark is passed over, as by lasR.
    assert!(pipeline::read(format!("\u{feff}{good}\r\n").as_bytes()).is_ok());
}

/// EN-1, EN-2: which stages make a pipeline.
#[test]
fn readers_and_identifiers() {
    let reader = json!({"algoname": "reader"});
    let summarise = json!({"algoname": "summarise"});
    let info = json!({"algoname": "info"});
    for (stages, expected) in [
        (json!([]), "invalid pipeline: it has no reader"),
        (json!([info]), "invalid pipeline: it has no reader"),
        (
            json!([reader, reader]),
            "stage 2, 'reader': the pipeline has a reader already",
        ),
        (
            json!([summarise, reader]),
            "stage 1, 'summarise': it needs points, and no reader",
        ),
        (
            json!([{"algoname": "nothing", "stream": true}, reader]),
            "stage 1, 'nothing': it needs points",
        ),
        (
            json!([reader, {"algoname": "build_catalog"}]),
            "stage 2, 'build_catalog': it must be the first stage",
        ),
    ] {
        let message = refusal(&document(stages));
        assert!(message.starts_with(expected), "{message}, not {expected}");
    }
    // The number is that of the element of the document.
    let mut twice = cataloged(&json!({}), json!({}));
    twice["pipeline"]
        .as_array_mut()
        .unwrap()
        .push(reader.clone());
    assert!(refusal(&twice).starts_with("stage 3, 'reader'"));

    let looping = json!([{"algoname": "nothing", "loop": true}, reader]);
    assert!(refusal(&document(looping)).starts_with("stage 1, 'nothing': it needs points"));

    // A stage object used twice, as lasR's builders write it (D111).
    let twice = json!({"algoname": "summarise", "uid": "a"});
    let twice = pipeline(&document(json!([reader, twice, twice])));
    let uids: Vec<_> = twice.stages().iter().map(|s| s.uid().unwrap()).collect();
    assert_eq!(uids, ["stage-1", "a", "a"]);

    // Places are those of the document, for messages and for names.
    let placed = pipeline(&cataloged(&json!({}), json!({})));
    assert_eq!(placed.stages()[0].uid(), Some("stage-2"));
    let name = placed.stage_name(0).unwrap().to_string();
    assert_eq!(name, "stage 2, 'reader'");
    assert_eq!(placed.stage_name(1), None);

    // Stages that need no points may come before the reader.
    let stop = json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": 2});
    let crs = json!({"algoname": "set_crs", "epsg": 3005});
    let nothing = json!({"algoname": "nothing"});
    let before = pipeline(&document(json!([
        info, stop, crs, nothing, reader, summarise
    ])));
    let uids: Vec<_> = before.stages().iter().map(|s| s.uid().unwrap()).collect();
    assert_eq!(
        uids,
        [
            "stage-1", "stage-2", "stage-3", "stage-4", "stage-5", "stage-6"
        ]
    );

    // A name that is made is not one that is given.
    let taken = json!([reader, {"algoname": "info", "uid": "stage-1"}, {"algoname": "info", "uid": "stage-1_"}]);
    let taken = pipeline(&document(taken));
    assert_eq!(taken.stages()[0].uid(), Some("stage-1__"));
}

/// EN-5: which of `build_catalog` and `processing` counts.
#[test]
fn the_catalog_comes_from_one_place() {
    let own = pipeline(&json!({
        "processing": {"files": ["b.las", "s3://bucket/c.laz"], "buffer": 2.5},
        "pipeline": [{"algoname": "reader"}],
    }));
    let files = ["b.las", "s3://bucket/c.laz"].map(|f| Location::parse(f).unwrap());
    assert_eq!(own.catalog().files, files);
    // lasR truncates it to 2 (V146).
    assert_eq!(own.catalog().buffer, 2.5);

    let keys = json!({"buffer": 5, "chunk": 100, "noprocess": [true, false]});
    let both = cataloged(
        &keys,
        json!({"files": "b.las", "buffer": 1, "chunk": 100.0}),
    );
    let catalog = pipeline(&both).catalog().clone();
    assert_eq!(catalog.files, [Location::parse("a.las").unwrap()]);
    assert_eq!((catalog.buffer, catalog.chunk), (5.0, 100.0));
    assert_eq!(catalog.noprocess, Some(vec![true, false]));
    let empty = pipeline(&cataloged(&json!({"noprocess": []}), json!({})));
    assert_eq!(empty.catalog().noprocess, Some(vec![]));
    assert_eq!(
        pipeline(&cataloged(&json!({}), json!({})))
            .catalog()
            .noprocess,
        None
    );
    assert_eq!(
        warnings(&both),
        [
            "`processing`: the key 'files' has no effect: `build_catalog` gives the files",
            "`processing`: the key 'buffer' has no effect: `build_catalog` gives another value, \
             which is used",
        ]
    );
    let ignored = json!({
        "processing": {"files": ["b.las"], "chunk": 100, "ncore": 2},
        "pipeline": [{"algoname": "reader"}],
    });
    assert_eq!(pipeline(&ignored).catalog().chunk, 0.0);
    assert_eq!(
        warnings(&ignored),
        [
            "`processing`: the key 'chunk' has no effect: it is read from `build_catalog` only",
            "`processing`: the key 'ncore' is unknown and is ignored",
        ]
    );
    // Without `processing` at all, or with `null`, every option has its default.
    let mut without = cataloged(&json!({}), Value::Null);
    let options = pipeline(&without).options().clone();
    without.as_object_mut().unwrap().remove("processing");
    assert_eq!(*pipeline(&without).options(), options);
    assert_eq!(options, pipeline::Options::default());
}

/// EN-6: files processed alone.
#[test]
fn independent_files() {
    let asked = json!({"independent_files": true});
    for (keys, processing, expected) in [
        (json!({}), json!({}), false),
        (asked.clone(), json!({}), true),
        (json!({}), asked.clone(), true),
        // `processing` counts first.
        (asked.clone(), json!({"independent_files": false}), false),
        (json!({"independent_files": false}), asked.clone(), true),
        (
            asked.clone(),
            json!({"independent_files": false, "buffer": 5}),
            false,
        ),
    ] {
        let made = pipeline(&cataloged(&keys, processing));
        assert_eq!(made.catalog().independent_files, expected, "{keys}");
    }
    let refused = "invalid pipeline: `independent_files` requires a `buffer` and a `chunk` of 0";
    for (keys, processing) in [
        (json!({"independent_files": true, "buffer": 5}), json!({})),
        (json!({"independent_files": true, "chunk": 5}), json!({})),
        // Also when they count for nothing else, as in lasR.
        (asked.clone(), json!({"buffer": 5})),
        (asked.clone(), json!({"chunk": 5})),
        (json!({"buffer": 5}), asked.clone()),
    ] {
        assert_eq!(refusal(&cataloged(&keys, processing)), refused);
    }
    let own = json!({
        "processing": {"files": "a.las", "chunk": 5, "independent_files": true},
        "pipeline": [{"algoname": "reader"}],
    });
    assert_eq!(refusal(&own), refused);
}

/// EN-6: one thread count.
#[test]
fn threads() {
    let threads = |processing: Value| {
        let options = pipeline(&cataloged(&json!({}), processing))
            .options()
            .clone();
        options.threads(NonZeroUsize::new(12).unwrap()).get()
    };
    for (processing, expected) in [
        (json!({}), 1),
        (json!({"ncores": [4, 0]}), 4),
        (json!({"ncores": 4}), 4),
        (json!({"ncores": 4.0}), 4),
        (json!({"ncores": []}), 1),
        (json!({"ncores": null}), 1),
        (json!({"ncores": [40, 0]}), 12),
        // Every thread there is, as lasR through OpenMP.
        (json!({"ncores": [0, 0]}), 12),
        (json!({"ncores": 0, "strategy": "concurrent-points"}), 12),
        (json!({"ncores": [2, 0], "strategy": "nested"}), 2),
        (json!({"ncores": [0, 2], "strategy": "nested"}), 12),
        (
            json!({"ncores": [4, 0], "strategy": "concurrent-points"}),
            4,
        ),
        (json!({"ncores": [4, 0], "strategy": "concurrent-files"}), 4),
        (json!({"ncores": [4, 0], "strategy": "sequential"}), 1),
        (json!({"ncores": [2, 3], "strategy": "nested"}), 6),
        (json!({"ncores": [4, 4], "strategy": "nested"}), 12),
        (
            json!({"ncores": [i64::MAX, i64::MAX], "strategy": "nested"}),
            12,
        ),
    ] {
        assert_eq!(threads(processing.clone()), expected, "{processing}");
    }
    for (processing, expected) in [
        (json!({"ncores": [-3, 0]}), "from 0"),
        (json!({"ncores": [2, -1], "strategy": "nested"}), "from 0"),
        (json!({"ncores": [2], "strategy": "nested"}), "two numbers"),
        (
            json!({"ncores": [1.5]}),
            "`ncores` must be an array of integers",
        ),
        (json!({"strategy": "foo"}), "and is 'foo'"),
        (
            json!({"progress": 1}),
            "`progress` must be a boolean, and is a number",
        ),
    ] {
        let message = refusal(&cataloged(&json!({}), processing));
        assert!(message.starts_with("invalid pipeline: "), "{message}");
        assert!(message.contains(expected), "{message}, not {expected}");
    }
}

/// EN-50: what stands for a list, a whole number or nothing.
#[test]
fn forms_that_lasr_reads() {
    let one = after_reader(json!({"algoname": "summarise", "metrics": "z_max", "filter": "Z > 1"}));
    let list = after_reader(
        json!({"algoname": "summarise", "metrics": ["z_max"], "filter": ["", "Z > 1"]}),
    );
    assert_eq!(pipeline(&one), pipeline(&list));
    let none = after_reader(json!({"algoname": "summarise", "metrics": null, "filter": []}));
    let empty = after_reader(json!({"algoname": "summarise", "metrics": [], "filter": ""}));
    assert_eq!(pipeline(&none), pipeline(&empty));
    let circle = |x: Value, y: Value, r: Value| {
        document(json!([{"algoname": "reader", "xcenter": x, "ycenter": y, "radius": r}]))
    };
    assert_eq!(
        pipeline(&circle(json!(1), json!(2), json!(3))),
        pipeline(&circle(json!([1.0]), json!([2.0]), json!([3.0])))
    );
    // What pylasr says of its function is passed over.
    let callback = |more: Value| {
        let mut stage = json!({"algoname": "callback", "expose": more["expose"]});
        for key in ["fun", "args", "no_las_update"] {
            if let Some(value) = more.get(key) {
                stage[key] = value.clone();
            }
        }
        pipeline(&after_reader(stage))
    };
    let of_letters = callback(json!({"expose": "zti", "fun": "0x55", "args": "0x56",
        "no_las_update": true}));
    assert_eq!(
        of_letters,
        callback(json!({"expose": ["Intensity", "gpstime", "z"]}))
    );
    let version =
        |v: Value| after_reader(json!({"algoname": "write_las", "output": "a.las", "version": v}));
    assert_eq!(pipeline(&version(json!(2.0))), pipeline(&version(json!(2))));
    let times = |v: Value| {
        let mut stage = json!({"algoname": "write_las", "output": "a.las"});
        if !v.is_null() {
            stage["gps_time_type"] = v;
        }
        pipeline(&after_reader(stage)).stages()[1]
            .operation()
            .clone()
    };
    for (value, expected) in [
        (json!("week"), Some(GpsTimeType::Week)),
        (json!("adjusted"), Some(GpsTimeType::AdjustedStandard)),
        (Value::Null, None),
    ] {
        let Operation::WriteLas { gps_time_type, .. } = times(value) else {
            panic!("no write_las")
        };
        assert_eq!(gps_time_type, expected);
    }

    // Of keys of one name the last counts.
    let text = after_reader(json!({"algoname": "summarise", "zwbin": 3})).to_string();
    let twice = text.replace("\"zwbin\":3", "\"zwbin\":\"x\",\"zwbi\\u006e\":3");
    assert_ne!(text, twice);
    assert_eq!(
        pipeline::read(twice.as_bytes()),
        pipeline::read(text.as_bytes())
    );

    // Top-level keys are ignored.
    let mut commented = after_reader(json!({"algoname": "info"}));
    commented["_comment"] = json!("a comment");
    assert_eq!(warnings(&commented), [""; 0]);
}

/// The types of `add_attribute`, those of `LASRaddattribute::set_parameters`.
#[test]
fn types_of_attributes() {
    for (data_type, storage) in [
        ("uchar", "u8"),
        ("char", "i8"),
        ("ushort", "u16"),
        ("short", "i16"),
        ("uint", "u32"),
        ("int", "i32"),
        ("uint64", "u64"),
        ("int64", "i64"),
        ("float", "f32"),
        ("double", "f64"),
    ] {
        let mut stage = json!({"algoname": "add_attribute", "name": "A", "description": "d"});
        stage["data_type"] = data_type.into();
        let made = pipeline(&after_reader(stage));
        let Operation::AddAttribute(attribute) = made.stages()[1].operation() else {
            panic!()
        };
        assert_eq!(attribute.storage().to_string(), storage);
        assert_eq!(attribute.scaling(), lasrust_core::Scaling::IDENTITY);
    }
}

/// Values that lasR takes for something else than they say, or passes over
/// (V140 to V144), and those it refuses as well.
#[test]
fn values_that_are_refused() {
    let coordinates = "editing the coordinates of points is not allowed";
    for (stage, expected) in [
        (
            json!({"algoname": "summarise", "filter": null}),
            "`filter` must be an array of strings, and is null",
        ),
        (
            json!({"algoname": "summarise", "filter": 5}),
            "`filter` must be an array of strings, and is a number",
        ),
        (
            json!({"algoname": "summarise", "filter": ["Z > 1", 5]}),
            "`filter` must be an array of strings, and holds something else",
        ),
        (
            json!({"algoname": "summarise", "zwbin": "2"}),
            "`zwbin` must be a number, and is a string",
        ),
        (
            json!({"algoname": "summarise", "zwbin": true}),
            "`zwbin` must be a number, and is a boolean",
        ),
        (
            json!({"algoname": "summarise", "zwbin": null}),
            "`zwbin` must be a number, and is null",
        ),
        (
            json!({"algoname": "summarise", "zwbin": 0}),
            "`zwbin` must be a number above 0",
        ),
        (
            json!({"algoname": "summarise", "iwbin": -2}),
            "`iwbin` must be a number above 0",
        ),
        (
            json!({"algoname": "callback", "expose": "xq"}),
            "`expose` has 'q', which names no attribute",
        ),
        (
            json!({"algoname": "callback", "expose": ""}),
            "`expose` names no attribute",
        ),
        (
            json!({"algoname": "callback", "expose": []}),
            "`expose` names no attribute",
        ),
        (
            json!({"algoname": "callback", "expose": [1]}),
            "`expose` must be an array of strings, and holds something else",
        ),
        (
            json!({"algoname": "keep_latest", "res": 0}),
            "`res` must be a number above 0",
        ),
        (
            json!({"algoname": "keep_latest", "res": 1, "window": 0}),
            "`window` must be a number above 0",
        ),
        (
            json!({"algoname": "keep_latest", "res": 1, "use_attribute": ""}),
            "`use_attribute` names no attribute",
        ),
        (
            json!({"algoname": "multichm", "ws": 3, "report": "top"}),
            "`report` must be `z` or `zrep`, and is 'top'",
        ),
        (
            json!({"algoname": "multichm", "ws": 3, "layer_thickness": 0}),
            "`layer_thickness` must be a number above 0",
        ),
        (
            json!({"algoname": "multichm", "ws": 3, "cover_min": -2}),
            "`cover_min` must be a number from -1",
        ),
        (
            json!({"algoname": "multichm", "ws": 3, "res": 0}),
            "`res` must be a number above 0",
        ),
        (
            json!({"algoname": "classify_with_ptd", "distance": 0}),
            "`distance` must be a number above 0",
        ),
        (
            json!({"algoname": "classify_with_ptd", "res": -1}),
            "`res` must be a number above 0",
        ),
        (
            json!({"algoname": "classify_with_ptd", "res": 1e60}),
            "`res` must be a number above 0",
        ),
        (
            json!({"algoname": "classify_with_ptd", "spacing": 1e-60}),
            "`spacing` must be a number above 0",
        ),
        (
            json!({"algoname": "classify_with_ptd", "angle": 91}),
            "`angle` must be a number of degrees from 0 to 90",
        ),
        (
            json!({"algoname": "classify_with_ptd", "buffer_size": -1}),
            "`buffer_size` must be 0 or a number above it",
        ),
        (
            json!({"algoname": "classify_with_ptd", "max_iter": -1}),
            "`max_iter` must be a whole number from 0 to 2147483647",
        ),
        (
            json!({"algoname": "classify_with_ptd", "class": 256}),
            "`class` must be a class from 0 to 255",
        ),
        (
            json!({"algoname": "sampling_voxel"}),
            "the key `res` is missing",
        ),
        (
            json!({"algoname": "sampling_voxel", "res": 0}),
            "`res` must be a number above 0",
        ),
        (
            json!({"algoname": "sampling_voxel", "res": 1, "method": "max"}),
            "`method` must be `random`, and is 'max'",
        ),
        (
            json!({"algoname": "sampling_voxel", "res": 1, "shuffle_size": 3000000000u32}),
            "`shuffle_size` is out of range",
        ),
        (
            json!({"algoname": "sampling_pixel", "res": 1, "method": "mean"}),
            "`method` must be `random` or `min` or `max`, and is 'mean'",
        ),
        (
            json!({"algoname": "sampling_pixel", "res": 1, "method": "max", "use_attribute": " "}),
            "`use_attribute` names no attribute",
        ),
        (
            json!({"algoname": "sampling_poisson"}),
            "the key `distance` is missing",
        ),
        (
            json!({"algoname": "sampling_poisson", "distance": 1e200}),
            "`distance` is too small or too large to be compared",
        ),
        (
            json!({"algoname": "filter_grid", "res": 1, "operator": "mean"}),
            "`operator` must be `min` or `max`, and is 'mean'",
        ),
        (
            json!({"algoname": "classify_with_ivf", "res_y": 0}),
            "`res_y` must be a number above 0",
        ),
        (
            json!({"algoname": "classify_with_ivf", "n": -1}),
            "`n` must be a number of points from 0 to 4294967295",
        ),
        (
            json!({"algoname": "classify_with_ivf", "n": 5_000_000_000u64}),
            "`n` must be a number of points from 0 to 4294967295",
        ),
        (
            json!({"algoname": "classify_with_ivf", "class": 256}),
            "`class` must be a class from 0 to 255",
        ),
        (
            json!({"algoname": "sort", "filter": ["Z > 1"]}),
            "it takes no `filter`, and would change every point",
        ),
        (
            json!({"algoname": "classify_with_csf", "cloth_resolution": 0}),
            "`cloth_resolution` must be a number above 0",
        ),
        (
            json!({"algoname": "classify_with_csf", "cloth_resolution": 1e-60}),
            "`cloth_resolution` must be a number above 0",
        ),
        (
            json!({"algoname": "classify_with_csf", "cloth_resolution": 1e60}),
            "`cloth_resolution` must be a number above 0",
        ),
        (
            json!({"algoname": "classify_with_csf", "time_step": -0.65}),
            "`time_step` must be a number above 0",
        ),
        (
            json!({"algoname": "classify_with_csf", "class_threshold": -1}),
            "`class_threshold` must be a number from 0",
        ),
        (
            json!({"algoname": "classify_with_csf", "rigidness": -1}),
            "`rigidness` must be a whole number from 0 to 2147483647",
        ),
        (
            json!({"algoname": "classify_with_csf", "iterations": 3000000000u32}),
            "`iterations` must be a whole number from 0 to 2147483647",
        ),
        (
            json!({"algoname": "classify_with_csf", "class": 256}),
            "`class` must be a class from 0 to 255",
        ),
        (
            json!({"algoname": "classify_with_sor", "k": 1}),
            "`k` must be a number of neighbours from 2",
        ),
        (
            json!({"algoname": "classify_with_sor", "k": -8}),
            "`k` must be a number of neighbours from 2",
        ),
        (
            json!({"algoname": "classify_with_sor", "k": 2.5}),
            "`k` must be an integer, and has a fraction",
        ),
        (
            json!({"algoname": "classify_with_ipf", "radius": 0}),
            "`radius` must be a number above 0",
        ),
        (
            json!({"algoname": "classify_with_ipf", "radius": -1}),
            "`radius` must be a number above 0",
        ),
        (
            json!({"algoname": "neighborhood_metrics", "connect": "t", "k": 3}),
            "`metrics` must name at least one metric",
        ),
        (
            json!({"algoname": "neighborhood_metrics", "k": 3, "metrics": ["count", "z_max", "count"]}),
            "`metrics` has 'count' twice, and a feature cannot have two attributes of one name",
        ),
        (
            json!({"algoname": "neighborhood_metrics", "metrics": "count"}),
            "it needs a number of neighbours in `k`, a radius in `r`, or both, above 0",
        ),
        (
            json!({"algoname": "neighborhood_metrics", "k": 1, "metrics": "count"}),
            "`connect`, the `uid` of an earlier stage that makes trees, is missing",
        ),
        (
            json!({"algoname": "svd", "features": "n"}),
            "it needs a number of neighbours in `k`, a radius in `r`, or both, above 0",
        ),
        (
            json!({"algoname": "svd", "k": -1}),
            "`k` must be a number of neighbours from 0",
        ),
        (
            json!({"algoname": "svd", "k": 8, "r": -1}),
            "`r` must be a number from 0",
        ),
        (
            json!({"algoname": "svd", "k": 8, "features": "nA"}),
            "`features` must hold letters of `CEapslocein`, or `*` for all: no feature has the \
             letter 'A'",
        ),
        (
            json!({"algoname": "classify_with_ipf", "n": -1}),
            "`n` must be a number of points from 0",
        ),
        (
            json!({"algoname": "classify_with_ipf", "class": 256}),
            "`class` must be a class from 0 to 255",
        ),
        (
            json!({"algoname": "local_maximum"}),
            "the key `ws` is missing",
        ),
        (
            json!({"algoname": "local_maximum", "ws_lut": []}),
            "the key `ws` is missing",
        ),
        (
            json!({"algoname": "local_maximum", "ws": 0}),
            "`ws` must be a number above 0",
        ),
        (
            json!({"algoname": "local_maximum", "ws_lut": [2, -1]}),
            "`ws_lut` must hold numbers above 0",
        ),
        (
            json!({"algoname": "local_maximum", "ws_lut": [2], "ws_lut_step": 0}),
            "`ws_lut_step` must be a number above 0",
        ),
        (
            json!({"algoname": "local_maximum", "ws": 5, "use_attribute": ""}),
            "`use_attribute`, the name of the attribute that is the highest at a top, is empty",
        ),
        (
            json!({"algoname": "local_maximum", "ws": 5, "store_in_attribute": "Z"}),
            "editing the coordinates of points is not allowed",
        ),
        (
            json!({"algoname": "edit_attribute", "value": 1}),
            "`attribute`, the name of the attribute to edit, is missing",
        ),
        (
            json!({"algoname": "edit_attribute", "attribute": "x"}),
            coordinates,
        ),
        (
            json!({"algoname": "add_attribute", "name": "A", "description": ""}),
            "the key `data_type` is missing",
        ),
        (
            json!({"algoname": "add_attribute", "data_type": "int", "description": ""}),
            "the key `name` is missing",
        ),
        (
            json!({"algoname": "add_attribute", "data_type": "int", "name": "A"}),
            "the key `description` is missing",
        ),
        (
            json!({"algoname": "add_attribute", "data_type": "int", "name": "A", "description": "", "scale": 0}),
            "`scale` must be a number other than 0, and `offset` a number",
        ),
        (
            json!({"algoname": "remove_attributes"}),
            "it names no attribute, in `name`, `names` or `keep`",
        ),
        (
            json!({"algoname": "remove_attributes", "names": ["Z"]}),
            "removing the coordinates of points is not allowed",
        ),
        (
            json!({"algoname": "remove_attributes", "names": ["A"], "keep": ["B"]}),
            "it takes one of `name`, `names` and `keep`, not several",
        ),
        (
            json!({"algoname": "keep_attributes", "names": ["A"]}),
            "it takes the attributes to keep in `keep`, no other key",
        ),
        (
            json!({"algoname": "keep_attributes", "name": "A", "keep": ["A"]}),
            "it takes the attributes to keep in `keep`, no other key",
        ),
        (
            json!({"algoname": "set_crs"}),
            "it gives no CRS: neither an EPSG code above 0 in `epsg` nor a `wkt`",
        ),
        (
            json!({"algoname": "set_crs", "epsg": 0, "wkt": ""}),
            "it gives no CRS: neither an EPSG code above 0 in `epsg` nor a `wkt`",
        ),
        (
            json!({"algoname": "transform_crs"}),
            "it gives no CRS: neither an EPSG code above 0 in `epsg` nor a `wkt`",
        ),
        (
            json!({"algoname": "transform_crs", "epsg": -5}),
            "`epsg` is not an EPSG code",
        ),
        // Beyond the 32 bits with a sign in which lasR reads it.
        (
            json!({"algoname": "set_crs", "epsg": 3000000000u32}),
            "`epsg` is not an EPSG code",
        ),
        (
            json!({"algoname": "set_crs", "epsg": -5}),
            "`epsg` is not an EPSG code",
        ),
        (
            json!({"algoname": "set_crs", "epsg": 26917.5}),
            "`epsg` must be an integer, and has a fraction",
        ),
        (
            json!({"algoname": "stop_if"}),
            "the key `condition` is missing",
        ),
        (
            json!({"algoname": "stop_if", "condition": "foo"}),
            "`condition` must be `outside_bbox` or `chunk_id_below`, and is 'foo'",
        ),
        // lasR reads 2 here, and would stop nearly no chunk.
        (
            json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": 4294967298i64}),
            "`index` is out of range",
        ),
        (
            json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": 1e17}),
            "`index` must be an integer, and is too large",
        ),
        (
            json!({"algoname": "stop_if", "condition": "chunk_id_below"}),
            "the key `index` is missing",
        ),
        (
            json!({"algoname": "stop_if", "condition": "outside_bbox", "xmin": 0, "xmax": 1, "ymin": 0}),
            "the key `ymax` is missing",
        ),
        (
            json!({"algoname": "stop_if", "condition": "outside_bbox", "xmin": 2, "xmax": 1, "ymin": 0, "ymax": 1}),
            "its box is inside out",
        ),
        (
            json!({"algoname": "rasterize", "method": "max"}),
            "the key `res` is missing",
        ),
        (
            json!({"algoname": "rasterize", "res": 1}),
            "the key `method` is missing",
        ),
        (
            json!({"algoname": "rasterize", "res": 1, "method": []}),
            "`method` names no metric",
        ),
        (
            json!({"algoname": "rasterize", "res": 0, "method": "max"}),
            "`res` must be a number above 0",
        ),
        (
            json!({"algoname": "focal", "connect": "a"}),
            "`size` is missing",
        ),
        (
            json!({"algoname": "focal", "connect": "a", "size": -1}),
            "`size` must be a number of 0 or more",
        ),
        (
            json!({"algoname": "focal", "connect": "a", "size": 1, "fun": "mode"}),
            "`fun` must be mean, median, sum, min or max, not 'mode'",
        ),
        (
            json!({"algoname": "pit_fill", "connect": "a", "lap_size": 0}),
            "`lap_size` must be a number of cells of 1 or more",
        ),
        (
            json!({"algoname": "pit_fill", "connect": "a", "med_size": 5_000_000_000_u64}),
            "`med_size` must be a number of cells of 1 or more",
        ),
        (
            json!({"algoname": "pit_fill", "connect": "a", "dil_radius": -1}),
            "`dil_radius` must be a number of cells of 0 or more",
        ),
        (
            json!({"algoname": "pit_fill", "connect": "a", "filter": "Z > 1"}),
            "it takes no `filter`",
        ),
        (
            json!({"algoname": "spikefree", "res": -1}),
            "`res` must be a number above 0",
        ),
        (
            json!({"algoname": "spikefree", "freeze_distance": -0.5}),
            "`freeze_distance` must be a number of 0 or more",
        ),
        (
            json!({"algoname": "spikefree", "height_buffer": 0}),
            "`height_buffer` must be a number above 0",
        ),
        (
            json!({"algoname": "rasterize", "res": 1, "method": "max", "default_value": 1e300}),
            "`default_value` does not fit in a 32-bit number",
        ),
        (
            json!({"algoname": "write_las"}),
            "`output`, the file to write, is missing",
        ),
        (
            json!({"algoname": "write_las", "output": "a.las", "version": 2.9}),
            "`version` must be an integer, and has a fraction",
        ),
        (
            json!({"algoname": "write_las", "output": "a.las", "version": 258}),
            "`version` must be a minor version of LAS from 0 to 4",
        ),
        (
            json!({"algoname": "write_las", "output": "a.las", "version": -1}),
            "`version` must be a minor version of LAS from 0 to 4",
        ),
        (
            json!({"algoname": "write_las", "output": "a.las", "pdrf": 255}),
            "`pdrf` must be a point format from 0 to 10",
        ),
        (
            json!({"algoname": "write_las", "output": "a.las", "gps_time_type": "Week"}),
            "`gps_time_type` must be `week` or `adjusted`, and is 'Week'",
        ),
        (
            json!({"algoname": "write_las", "output": "a.las", "gps_time_type": 0}),
            "`gps_time_type` must be a string, and is a number",
        ),
        (
            json!({"algoname": "write_las", "output": "a.las", "version": 2, "pdrf": 7}),
            "`pdrf` 7 needs a `version` of 4 or more, and `version` is 2",
        ),
    ] {
        let name = stage["algoname"].as_str().unwrap().to_owned();
        let message = refusal(&after_reader(stage));
        assert_eq!(message, format!("stage 2, '{name}': {expected}"));
    }
    for (reader, expected) in [
        // lasR reads the whole catalog (V141).
        (
            json!({"xcenter": [], "ycenter": [], "radius": []}),
            "`xcenter`, `ycenter`, `radius` hold no query",
        ),
        (
            json!({"xcenter": null, "ycenter": null, "radius": null}),
            "`xcenter`, `ycenter`, `radius` hold no query",
        ),
        (
            json!({"xmin": [], "ymin": [], "xmax": [], "ymax": []}),
            "`xmin`, `ymin`, `xmax`, `ymax` hold no query",
        ),
        (
            json!({"xcenter": [1, 2], "ycenter": [1], "radius": [1]}),
            "`xcenter`, `ycenter`, `radius` must hold as many numbers as one another",
        ),
        (
            json!({"radius": [1]}),
            "`xcenter`, `ycenter`, `radius` must hold as many numbers as one another",
        ),
        (
            json!({"xcenter": [1, 2], "ycenter": [1, 2], "radius": [1, 0]}),
            "the radius of circle 2 is not above 0",
        ),
        (
            json!({"xmin": [0, 5], "ymin": [0, 0], "xmax": [1, 4], "ymax": [1, 1]}),
            "rectangle 2 has a minimum above its maximum",
        ),
        (
            json!({"xmin": ["0"], "ymin": [0], "xmax": [1], "ymax": [1]}),
            "`xmin` must be an array of numbers, and holds something else",
        ),
    ] {
        let mut stage = reader;
        stage["algoname"] = "reader".into();
        let message = refusal(&document(json!([stage])));
        assert_eq!(message, format!("stage 1, 'reader': {expected}"));
    }
    for (keys, expected) in [
        (
            json!({"files": []}),
            "stage 1, 'build_catalog': it names no input file",
        ),
        (
            json!({"files": null}),
            "stage 1, 'build_catalog': it names no input file",
        ),
        (
            json!({"buffer": -5}),
            "stage 1, 'build_catalog': `buffer` must be a number from 0",
        ),
        (
            json!({"chunk": -5}),
            "stage 1, 'build_catalog': `chunk` must be a number from 0",
        ),
        (
            json!({"type": "foo"}),
            "stage 1, 'build_catalog': `type` must be `files`, and is 'foo'",
        ),
        // lasR reads this list from an array alone, as `names` and `keep`.
        (
            json!({"noprocess": true}),
            "stage 1, 'build_catalog': `noprocess` must be an array of booleans, and is a boolean",
        ),
        (
            json!({"noprocess": null}),
            "stage 1, 'build_catalog': `noprocess` must be an array of booleans, and is null",
        ),
        (
            json!({"noprocess": [1]}),
            "stage 1, 'build_catalog': `noprocess` must be an array of booleans, and holds something else",
        ),
    ] {
        assert_eq!(refusal(&cataloged(&keys, json!({}))), expected);
    }
}

/// What the parsers of filters and metrics refuse is an error of the stage and
/// of the key, whichever way the stage was made (FX-1, FX-5, FX-10, FX-16).
#[test]
fn filters_and_metrics_are_parsed() {
    for (stage, expected) in [
        (
            json!({"algoname": "summarise", "filter": "Z >"}),
            "`filter`: the filter 'Z >' is not a",
        ),
        (
            json!({"algoname": "filter", "filter": ["Z > 1", "-keep_first"]}),
            "`filter`: '-keep_first' is a flag of the reader",
        ),
        (
            json!({"algoname": "edit_attribute", "attribute": "A", "filter": "head 5"}),
            "`filter`: 'head 5' is a filter of the reader",
        ),
        (
            json!({"algoname": "rasterize", "res": 1, "method": "max", "filter": "-depth 2"}),
            "`filter`: '-depth' is a flag of the reader",
        ),
        (
            json!({"algoname": "write_las", "output": "a.las", "filter": "-keep_class 2"}),
            "`filter`: '-keep_class' is a flag of the reader",
        ),
        (
            json!({"algoname": "summarise", "metrics": ["max", "z_foo"]}),
            "`metrics`: invalid metric 'z_foo'",
        ),
        (
            json!({"algoname": "rasterize", "res": 1, "method": "z_p101"}),
            "`method`: invalid metric 'z_p101'",
        ),
        // It takes no filter at all: no advice on how to write one.
        (
            json!({"algoname": "add_rgb", "filter": "-keep_first"}),
            "it takes no `filter`, and would",
        ),
    ] {
        let name = stage["algoname"].as_str().unwrap().to_owned();
        let message = refusal(&after_reader(stage));
        let expected = format!("stage 2, '{name}': {expected}");
        assert!(message.starts_with(&expected), "{message}, not {expected}");
    }
    let reader = |filter: &str| document(json!([{"algoname": "reader", "filter": filter}]));
    let message = refusal(&reader("-keep_random_fraction 0.1"));
    assert!(
        message.starts_with("stage 1, 'reader': `filter`: the reader flag"),
        "{message}"
    );
    // A long text is cut, and what acts on a terminal is escaped.
    let message = refusal(&reader(&format!("Z\u{202e}{}", "b".repeat(5000))));
    assert!(
        message.contains("'Z\\u{202e}bbb") && message.len() < 400,
        "{message}"
    );

    use lasrust_engine::pipeline::stages;
    let error = stages::summarise(2.0, 50.0, &["z_foo"], &[]).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("'summarise': `metrics`: invalid metric")
    );
    let error = stages::rasterize(1.0, 1.0, &["z_foo"], &[], "", None).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("'rasterize': `operators`: invalid metric")
    );
    let error = stages::delete_points(&["-keep_first"]).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("'filter': `filter`: '-keep_first'")
    );
}

/// The planner and the stages reach what was parsed through the model.
#[test]
fn what_was_parsed_is_in_the_model() {
    let texts = json!(["i > 5", "-depth 3 -keep_every_nth 2", "", "head 7"]);
    let made = pipeline(&document(json!([
        {"algoname": "reader", "filter": texts},
        {"algoname": "summarise", "filter": "class == 2", "metrics": ["z_max", "i_mean", "z_max"]},
    ])));
    let filter = made.stages()[0].filter();
    assert_eq!(
        filter.texts(),
        ["i > 5", "-depth 3 -keep_every_nth 2", "head 7"]
    );
    assert_eq!(filter.attributes(), ["Intensity"]);
    let reader = filter.of_reader().unwrap();
    assert_eq!(reader.depth(), Some(3));
    assert_eq!(reader.head().map(|n| n.get()), Some(7));
    assert!(reader.needs_record_numbers() && reader.needs_reading_order());
    assert!(filter.of_stage().is_none());

    let summarise = &made.stages()[1];
    assert!(summarise.filter().of_reader().is_none());
    assert_eq!(summarise.filter().of_stage().unwrap().conditions().len(), 1);
    assert_eq!(summarise.filter().attributes(), ["Classification"]);
    let Operation::Summarise { metrics, .. } = summarise.operation() else {
        panic!()
    };
    // In the order given, one given twice there twice (D115).
    assert_eq!(metrics.names(), ["z_max", "i_mean", "z_max"]);
    let set = metrics.set().metrics();
    assert_eq!(set.len(), 3);
    assert_eq!(set[0], set[2]);
    assert_eq!(metrics.set().attributes(), ["Z", "Intensity"]);

    // Side by side too: a band each.
    let stage =
        json!({"algoname": "rasterize", "res": 1, "method": ["max", "max"], "output": "a.tif"});
    let made = pipeline(&after_reader(stage));
    let Operation::Rasterize { method, .. } = made.stages()[1].operation() else {
        panic!()
    };
    assert_eq!(method.names(), ["max", "max"]);
    assert_eq!(method.set().metrics().len(), 2);
}

/// Two pipelines are equal when all of them is: the catalog, the options and
/// the stages.
#[test]
fn pipelines_that_differ_are_unequal() {
    let of = |keys: Value, processing| pipeline(&cataloged(&keys, processing));
    let one = of(json!({}), json!({}));
    assert_eq!(one, of(json!({}), json!({})));
    for (keys, processing) in [
        (json!({"files": ["b.las"]}), json!({})),
        (json!({"buffer": 5}), json!({})),
        (json!({"chunk": 100}), json!({})),
        (json!({"noprocess": [true]}), json!({})),
        (json!({}), json!({"ncores": 2})),
        (json!({}), json!({"progress": false})),
        (json!({}), json!({"verbose": true})),
        (json!({}), json!({"log_file": "l"})),
    ] {
        let other = of(keys.clone(), processing.clone());
        assert_ne!(one, other, "{keys} {processing}");
    }
    let mut longer = cataloged(&json!({}), json!({}));
    let stages = longer["pipeline"].as_array_mut().unwrap();
    stages.push(json!({"algoname": "info"}));
    assert_ne!(one, pipeline(&longer));
}

/// Forms of lists that lasR refuses too (EN-50), and values that no number or
/// text can hold.
#[test]
fn strict_lists_and_broken_values() {
    let list = |key: &str, found: &str| format!("`{key}` must be an array of strings, and {found}");
    for (keys, expected) in [
        (json!({"names": "Intensity"}), list("names", "is a string")),
        (json!({"names": null}), list("names", "is null")),
        (json!({"keep": "Intensity"}), list("keep", "is a string")),
        (
            json!({"keep": null, "names": ["Intensity"]}),
            list("keep", "is null"),
        ),
    ] {
        let mut stage = keys;
        stage["algoname"] = "remove_attributes".into();
        let message = refusal(&after_reader(stage));
        assert_eq!(message, format!("stage 2, 'remove_attributes': {expected}"));
    }
    for (keys, expected) in [
        (
            r#""uid":"\ud800""#,
            "`uid` must be a string, and holds an escape that is no character",
        ),
        (
            r#""filter":"\ud800""#,
            "`filter` must be an array of strings, and holds an escape that is no character",
        ),
        (
            r#""zwbin":1e400"#,
            "`zwbin` must be a number, and is too large",
        ),
    ] {
        let text = format!(
            r#"{{"processing":{{"files":"a"}},"pipeline":[{{"algoname":"reader"}},{{"algoname":"summarise",{keys}}}]}}"#
        );
        let message = pipeline::read(text.as_bytes()).unwrap_err().to_string();
        assert_eq!(message, format!("stage 2, 'summarise': {expected}"));
    }
}

/// An output that a stage does not write is passed over with a warning, and a
/// filter that it would ignore is an error (V144, D112).
#[test]
fn filters_and_outputs_without_effect() {
    let mut stage = json!({"algoname": "add_rgb", "filter": [""], "output": "a.tif", "foo": 1});
    assert_eq!(
        warnings(&after_reader(stage.clone())),
        [
            "stage 2, 'add_rgb': the key 'output' has no effect: the stage does not use it",
            "stage 2, 'add_rgb': the key 'foo' is unknown and is ignored",
        ]
    );
    stage["filter"] = json!(["", "Z > 1"]);
    let refused = "it takes no `filter`, and would change every point";
    let message = refusal(&after_reader(stage));
    assert_eq!(message, format!("stage 2, 'add_rgb': {refused}"));
    let message = refusal(&after_reader(
        json!({"algoname": "transform_crs", "epsg": 1, "filter": "Z > 1"}),
    ));
    assert_eq!(message, format!("stage 2, 'transform_crs': {refused}"));
    let changing = refused;
    let refused = "it takes no `filter`";
    for name in ["info", "set_crs", "nothing", "stop_if"] {
        let mut stage = json!({"algoname": name, "filter": "Z > 1", "epsg": 1});
        stage["condition"] = "chunk_id_below".into();
        stage["index"] = 1.into();
        assert!(refusal(&after_reader(stage)).ends_with(refused), "{name}");
    }
    let made = Stage::new(Operation::AddRgb, vec!["Z > 1".into()], "");
    assert!(made.unwrap_err().to_string().ends_with(changing));
    let keys = json!({"filter": [""], "output": "a.tif", "uid": "a"});
    assert_eq!(
        warnings(&cataloged(&keys, json!({}))),
        ["stage 1, 'build_catalog': the key 'output' has no effect: the stage does not use it"]
    );
    let keys = json!({"filter": "Z > 1", "output": "", "uid": "a"});
    let message = refusal(&cataloged(&keys, json!({})));
    assert_eq!(message, format!("stage 1, 'build_catalog': {refused}"));
    let used = json!({"algoname": "rasterize", "res": 1, "method": "max", "filter": "Z > 1"});
    let made = pipeline(&after_reader(used));
    let raster = &made.stages()[1];
    assert_eq!((raster.output(), raster.filter().texts().len()), (None, 1));
    assert!(matches!(
        raster.operation(),
        Operation::Rasterize { window: 1.0, .. }
    ));
}

/// Neither a message nor `Debug` shows what a location hides (IO-4), nor what
/// acts on a terminal.
#[test]
fn messages_quote_no_secret() {
    let signed = "https://user:pass@h.example/a.laz?sig=secret";
    let good = cataloged(&json!({"files": [signed]}), json!({}));
    let shown = format!("{:?}", read(&good).unwrap());
    assert!(shown.contains("h.example") && !shown.contains("secret") && !shown.contains("pass"));

    let bad = [
        cataloged(&json!({"files": ["gs://bucket/a?sig=secret"]}), json!({})),
        cataloged(&json!({"files": ["x https://h/a?sig=secret"]}), json!({})),
        cataloged(&json!({"files": {"a": "secret"}}), json!({})),
        cataloged(&json!({"buffer": "secret"}), json!({})),
        cataloged(
            &json!({"files": [signed], "noprocess": ["secret"]}),
            json!({}),
        ),
    ];
    for document in &bad {
        let message = refusal(document);
        assert!(!message.contains("secret"), "{message}");
    }
    assert!(refusal(&bad[0]).contains("in `files`: URLs of the scheme 'gs'"));

    // A location is cut in its middle, so that the reason stays.
    let long = format!("a\u{1b}\n{}://", "b".repeat(5000));
    let message = refusal(&cataloged(&json!({"files": [long]}), json!({})));
    assert!(
        message.contains("'a\\u{1b}\\nbbb") && message.contains("bbb…bbb"),
        "{message}"
    );
    assert!(message.ends_with("with nothing before it"), "{message}");
    assert!(message.len() < 500, "{message}");

    let name = format!("\u{1b}[31m\u{202e}{}", "a".repeat(100));
    let message = refusal(&after_reader(json!({"algoname": name})));
    let expected = format!("\\u{{1b}}[31m\\u{{202e}}{}…", "a".repeat(42));
    assert_eq!(
        message,
        format!("stage 2, '{expected}' is not a stage of lasR")
    );
}

/// What a COPC file is (IO-64): the keys count for a `.copc.laz` output alone.
#[test]
fn the_keys_of_copc_files() {
    let with = |output: &str, keys: Value| {
        let mut stage = json!({"algoname": "write_las", "output": output});
        let keys = keys.as_object().unwrap().clone();
        stage.as_object_mut().unwrap().extend(keys);
        after_reader(stage)
    };
    let options = |keys: Value| {
        let made = pipeline(&with("a.copc.laz", keys));
        match made.stages()[1].operation() {
            Operation::WriteLas { copc, .. } => **copc.as_ref().unwrap(),
            other => panic!("{other:?}"),
        }
    };
    let defaults = CopcOptions::default();
    let octree = defaults.octree;
    assert_eq!((octree.density, octree.max_points), (128, 100_000));
    assert_eq!((octree.max_depth, octree.max_extra_depth), (None, Some(1)));
    assert_eq!(options(json!({})), defaults);
    // What lasR writes for what its user did not give.
    let unset = json!({"max_depth": -1, "max_points_per_chunk": -1, "version": 4});
    assert_eq!(options(unset), defaults);

    let given = options(json!({
        "density": 256, "max_depth": 0, "max_extra_depth": -1, "max_points_per_chunk": 5000,
        "bbox": [0, 1, 2, 3, 4, 5], "experimental_writer": true,
    }));
    let octree = given.octree;
    assert_eq!((octree.density, octree.max_points), (256, 5000));
    assert_eq!((octree.max_depth, octree.max_extra_depth), (Some(0), None));
    assert_eq!(given.bbox, Some([0.0, 1.0, 2.0, 3.0, 4.0, 5.0]));

    for (key, value) in [
        ("density", json!(100)),
        ("density", json!(-1)),
        ("density", json!("normal")),
        ("max_depth", json!(17)),
        ("max_depth", json!(-2)),
        ("max_extra_depth", json!(17)),
        ("max_points_per_chunk", json!(99)),
        ("max_points_per_chunk", json!(2_147_483_648_u32)),
        ("bbox", json!([0, 1, 2, 3, 4])),
        ("bbox", json!([0, 1, 2, 3, 0, 5])),
        ("version", json!(2)),
    ] {
        let message = refusal(&with("a.copc.laz", json!({ (key): value })));
        assert!(message.contains(&format!("`{key}`")), "{message}");
    }

    let of_laz = with("a.laz", json!({"density": 7}));
    let told = warnings(&of_laz);
    assert!(
        told.len() == 1 && told[0].contains("the key 'density' is unknown"),
        "{told:?}"
    );
}

/// ST-41: the area of a reader, and what goes with it.
#[test]
fn areas_of_a_reader() {
    let square = "POLYGON ((0 0, 9 0, 9 9, 0 9, 0 0))";
    let reader = |more: Value| {
        let mut reader = json!({"algoname": "reader", "aoi": square});
        let more = more.as_object().unwrap().clone();
        reader.as_object_mut().unwrap().extend(more);
        document(json!([reader]))
    };
    let queries = |document: &Value| {
        let pipeline = pipeline(document);
        let Operation::Reader(queries) = pipeline.stages()[0].operation() else {
            panic!("no reader");
        };
        (queries.len(), queries.area().is_some())
    };
    assert_eq!(queries(&reader(json!({}))), (1, true));
    assert_eq!(queries(&reader(json!({"aoi": ""}))), (0, false));
    let two = json!({"xmin": [0, 5], "ymin": [0, 0], "xmax": [5, 9], "ymax": [9, 9]});
    assert_eq!(queries(&reader(two)), (2, true));
    // Two that overlap are three rectangles.
    let both = "MULTIPOLYGON (((0 0, 9 0, 9 9, 0 9, 0 0)), ((5 5, 12 5, 12 12, 5 12, 5 5)))";
    assert_eq!(queries(&reader(json!({"aoi": both}))), (3, true));
    for (more, expected) in [
        (
            json!({"aoi": "POINT (1 2)"}),
            "`aoi`: it must be a POLYGON or a MULTIPOLYGON in WKT",
        ),
        (json!({"aoi": 5}), "`aoi`"),
        (
            json!({"xcenter": [1], "ycenter": [1], "radius": [1]}),
            "`aoi` clips rectangles, and cannot be combined with circles",
        ),
    ] {
        let found = refusal(&reader(more));
        assert!(found.contains(expected), "{found}");
    }
}
