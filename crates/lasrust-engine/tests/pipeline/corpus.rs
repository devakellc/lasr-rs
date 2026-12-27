//! Every pipeline of the corpus (`tests/corpus`).

use std::num::NonZeroUsize;

use lasrust_algo::focal::Function;
use lasrust_algo::pit_fill::Parameters;
use lasrust_engine::pipeline::{
    CatalogOptions, Cloth, CopcOptions, Densification, Document, Extreme, Operation, Operator,
    Options, Pipeline, PixelMethod, Query, Stage, StopCondition, Windows, stages,
};
use lasrust_io::Location;
use serde_json::{Value, json};

use super::{cases, fuzz_pipeline, load, path, read};

/// The messages of the cases that are refused, in their order.
const REFUSED: [(&str, &str); 6] = [
    (
        "filter_text_after_number",
        "stage 3, 'summarise': `filter`: the filter 'Z > 205 & Z < 210' is not a condition: '205 & Z < 210' is not a decimal number; give several conditions as several filters",
    ),
    (
        "load_matrix_check",
        "stage 3, 'load_matrix': the matrix does not only turn and move points: it scales or shears them, which `check` false allows",
    ),
    (
        "processing_independent_files_query",
        "stage 2, 'reader': `independent_files` cannot be combined with queries",
    ),
    (
        "reader_flag_on_stage",
        "stage 3, 'summarise': `filter`: '-keep_first' is a flag of the reader: another stage takes conditions, such as 'ReturnNumber == 1'",
    ),
    (
        "reader_head_on_stage",
        "stage 3, 'summarise': `filter`: 'head 10' is a filter of the reader: another stage takes conditions only",
    ),
    (
        "summarise_metrics_name_tail",
        "stage 3, 'summarise': `metrics`: invalid metric 'z_p99_junk': 'junk' is none of max, min, mean, median, sd, cv, sum, count, mode, skew, kurt, p and above, the last two followed by a number",
    ),
];

#[test]
fn every_pipeline_is_read_without_a_warning() {
    let (mut refused, mut waiting) = (Vec::new(), Vec::new());
    for (name, file) in cases() {
        match read(&load(&file)) {
            Ok(document) => assert_eq!(document.warnings, [], "{name}"),
            Err(error) => {
                let error = error.to_string();
                let planned =
                    ["3", "4"].map(|phase| format!("it is planned for phase {phase} of lasrust"));
                if planned.iter().any(|planned| error.ends_with(planned)) {
                    waiting.push(name);
                } else {
                    refused.push((name, error));
                }
            }
        }
    }
    let expected = REFUSED.map(|(name, message)| (name.to_owned(), message.to_owned()));
    assert_eq!(refused, expected);
    assert_eq!(REFUSED.map(|(name, _)| name), fuzz_pipeline::REFUSED);
    let named = fuzz_pipeline::WAITING.iter().flat_map(|(_, cases)| *cases);
    let mut named: Vec<&str> = named.copied().collect();
    named.sort_unstable();
    waiting.sort_unstable();
    assert_eq!(waiting, named);
}

fn texts(value: &Value) -> Vec<&str> {
    let texts = value.as_array().map(Vec::as_slice).unwrap_or_default();
    texts
        .iter()
        .map(|t| t.as_str().expect("a string"))
        .collect()
}

fn numbers(value: &Value) -> Vec<f64> {
    let numbers = value.as_array().map(Vec::as_slice).unwrap_or_default();
    numbers.iter().map(number).collect()
}

fn number(value: &Value) -> f64 {
    value.as_f64().expect("a number")
}

fn string(value: &Value) -> &str {
    value.as_str().expect("a string")
}

fn boolean(value: &Value) -> bool {
    value.as_bool().expect("a boolean")
}

fn whole(value: &Value) -> i32 {
    value.as_i64().unwrap().try_into().unwrap()
}

/// The stage that a constructor makes from the arguments that lasR's was
/// given, taken from the JSON it wrote. A key that is not asked for here is
/// a failure.
fn construct(json: &Value) -> Stage {
    let mut keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut take = |key: &str| {
        keys.retain(|k| *k != key);
        &json[key]
    };
    let name = string(take("algoname"));
    let uid = string(take("uid"));
    let filter = texts(take("filter"));
    let output = string(take("output"));
    let made = match name {
        "reader" if json.get("xcenter").is_some() => {
            let [x, y, r] = ["xcenter", "ycenter", "radius"].map(|k| numbers(take(k)));
            stages::reader_circles(&x, &y, &r, &filter, None)
        }
        "reader" if json.get("xmin").is_some() => {
            let [a, b, c, d] = ["xmin", "ymin", "xmax", "ymax"].map(|k| numbers(take(k)));
            stages::reader_rectangles(&a, &b, &c, &d, &filter, None)
        }
        "reader" => stages::reader_coverage(&filter, None),
        "info" => stages::info(),
        "summarise" => {
            let [z, i] = ["zwbin", "iwbin"].map(|k| number(take(k)));
            stages::summarise(z, i, &texts(take("metrics")), &filter)
        }
        "filter" => stages::delete_points(&filter),
        "edit_attribute" => {
            stages::edit_attribute(&filter, string(take("attribute")), number(take("value")))
        }
        "add_attribute" => {
            let [t, n, d] = ["data_type", "name", "description"].map(|k| string(take(k)));
            stages::add_attribute(t, n, d, number(take("scale")), number(take("offset")))
        }
        "remove_attribute" => stages::remove_attribute(string(take("name"))),
        "remove_attributes" if json.get("keep").is_some() => {
            stages::keep_attributes(&texts(take("keep")))
        }
        "remove_attributes" => stages::remove_attributes(&texts(take("names"))),
        "add_rgb" => stages::add_rgb(),
        "remove_rgb" => stages::remove_rgb(),
        "set_crs" => match (number(take("epsg")), string(take("wkt"))) {
            (0.0, wkt) => stages::set_crs_wkt(wkt),
            (epsg, "") => stages::set_crs_epsg(epsg as u32),
            both => panic!("{both:?}"),
        },
        "stop_if" if json["condition"] == "outside_bbox" => {
            take("condition");
            let [a, b, c, d] = ["xmin", "ymin", "xmax", "ymax"].map(|k| number(take(k)));
            stages::stop_if_outside(a, b, c, d)
        }
        "stop_if" => {
            assert_eq!(take("condition"), "chunk_id_below");
            stages::stop_if_chunk_id_below(take("index").as_i64().unwrap().try_into().unwrap())
        }
        "nothing" => {
            let [r, s, l] = ["read", "stream", "loop"].map(|k| boolean(take(k)));
            stages::nothing(r, s, l)
        }
        "rasterize" if json.get("connect").is_some() => {
            assert!(filter.iter().all(|text| text.is_empty()), "{name}");
            let (res, connect) = (number(take("res")), string(take("connect")));
            stages::rasterize_triangulation(res, connect, output)
        }
        "rasterize" => {
            let [res, window] = ["res", "window"].map(|k| number(take(k)));
            let default = take("default_value").as_f64().map(|v| v as f32);
            stages::rasterize(
                res,
                window,
                &texts(take("method")),
                &filter,
                output,
                default,
            )
        }
        "triangulate" => {
            let max_edge = number(take("max_edge"));
            stages::triangulate(max_edge, &filter, string(take("use_attribute")), output)
        }
        "hulls" => {
            let connect = json.get("connect").map(|_| string(take("connect")));
            stages::hulls(connect, output)
        }
        "load_raster" => {
            let band = take("band").as_u64().unwrap().try_into().unwrap();
            stages::load_raster(string(take("file")), band)
        }
        "write_cog" => {
            stages::write_cog(string(take("connect")), output, string(take("resampling")))
        }
        "load_matrix" => {
            let matrix = numbers(take("matrix")).try_into().unwrap();
            stages::load_matrix(matrix, boolean(take("check")))
        }
        "transform_with" => {
            let operator = match string(take("operator")) {
                "-" => Operator::Subtract,
                "+" => Operator::Add,
                "=" => Operator::Set,
                other => panic!("{other}"),
            };
            let store = Some(string(take("store_in_attribute"))).filter(|name| !name.is_empty());
            let bilinear = boolean(take("bilinear"));
            stages::transform_with(string(take("connect")), operator, store, bilinear)
        }
        "spikefree" => {
            let [res, distance, height] =
                ["res", "freeze_distance", "height_buffer"].map(|k| number(take(k)));
            stages::spikefree(res, distance, height, &filter, output)
        }
        "focal" => {
            let fun = Function::from_name(string(take("fun"))).unwrap();
            stages::focal(string(take("connect")), number(take("size")), fun, output)
        }
        "pit_fill" => {
            let cells = |value: &Value| value.as_u64().unwrap().try_into().unwrap();
            let [lap, med, dil] = ["lap_size", "med_size", "dil_radius"].map(|k| cells(take(k)));
            let [thr_lap, thr_spk] = ["thr_lap", "thr_spk"].map(|k| number(take(k)) as f32);
            let parameters = Parameters::new(lap, thr_lap, thr_spk, med, dil).unwrap();
            stages::pit_fill(string(take("connect")), parameters, output)
        }
        "classify_with_ptd" => {
            let densification = Densification {
                distance: number(take("distance")),
                angle: number(take("angle")),
                res: number(take("res")),
                spacing: number(take("spacing")),
                max_iter: take("max_iter").as_u64().unwrap().try_into().unwrap(),
                // lasR's never writes it.
                ..Densification::default()
            };
            let class = take("class").as_u64().unwrap().try_into().unwrap();
            stages::classify_with_ptd(densification, class, &filter)
        }
        "write_las" => {
            let [version, pdrf] =
                ["version", "pdrf"].map(|k| take(k).as_u64().map(|v| u8::try_from(v).unwrap()));
            stages::write_las(output, &filter, boolean(take("keep_buffer")), version, pdrf)
        }
        "local_maximum" => {
            let ws = number(take("ws"));
            let windows = match json.get("ws_lut") {
                Some(_) => {
                    let [min, step] = ["ws_lut_min", "ws_lut_step"].map(|k| number(take(k)));
                    Windows::table(min, step, numbers(take("ws_lut")))
                }
                None => Windows::fixed(ws),
            };
            let (windows, min_height) = (windows.unwrap(), number(take("min_height")));
            if json.get("connect").is_some() {
                assert!(filter.iter().all(|text| text.is_empty()), "{name}");
                let connect = string(take("connect"));
                stages::local_maximum_raster(connect, windows, min_height, output)
            } else {
                let [attribute, store] =
                    ["use_attribute", "store_in_attribute"].map(|k| string(take(k)));
                let record = boolean(take("record_attributes"));
                let store = Some(store).filter(|name| !name.is_empty());
                let ws = windows;
                stages::local_maximum(ws, min_height, &filter, output, attribute, record, store)
            }
        }
        "sampling_voxel" => {
            assert_eq!(take("method"), "random");
            stages::sampling_voxel(number(take("res")), &filter, whole(take("shuffle_size")))
        }
        "sampling_pixel" => {
            let method = match string(take("method")) {
                "random" => PixelMethod::Random,
                "min" => PixelMethod::Min,
                "max" => PixelMethod::Max,
                other => panic!("{other}"),
            };
            let (res, size) = (number(take("res")), whole(take("shuffle_size")));
            stages::sampling_pixel(res, &filter, method, string(take("use_attribute")), size)
        }
        "sampling_poisson" => {
            let (distance, size) = (number(take("distance")), whole(take("shuffle_size")));
            stages::sampling_poisson(distance, &filter, size)
        }
        "filter_grid" => {
            let operation = match string(take("operator")) {
                "min" => Extreme::Lowest,
                "max" => Extreme::Highest,
                other => panic!("{other}"),
            };
            stages::filter_with_grid(number(take("res")), operation, &filter)
        }
        "classify_with_ivf" => {
            let res = ["res_x", "res_y", "res_z"].map(|k| number(take(k)));
            let [n, class] = ["n", "class"].map(|k| whole(take(k)));
            let (n, class) = (n.try_into().unwrap(), class.try_into().unwrap());
            stages::classify_with_ivf(&res, n, class, &filter)
        }
        "region_growing" => {
            let [raster, seeds] = ["connect1", "connect2"].map(|key| string(take(key)));
            let limits = ["th_tree", "th_seed", "th_cr", "max_cr"];
            let [tree, seed, mean, most] = limits.map(|key| number(take(key)));
            stages::region_growing(raster, seeds, tree, seed, mean, most, output)
        }
        "sort" => stages::sort_points(boolean(take("spatial"))),
        "write_lax" => {
            let [embedded, overwrite] = ["embedded", "overwrite"].map(|k| boolean(take(k)));
            stages::write_lax(embedded, overwrite)
        }
        "classify_with_csf" => {
            let mut single = |k| number(take(k)) as f32;
            let cloth = Cloth {
                class_threshold: single("class_threshold"),
                cloth_resolution: single("cloth_resolution"),
                time_step: single("time_step"),
                iterations: take("iterations").as_u64().unwrap().try_into().unwrap(),
                slope_smooth: boolean(take("slope_smooth")),
                // lasR's never writes it.
                rigidness: 1,
            };
            let class = take("class").as_u64().unwrap().try_into().unwrap();
            stages::classify_with_csf(cloth, class, &filter)
        }
        "classify_with_sor" => {
            let [k, class] = ["k", "class"].map(|key| take(key).as_u64().unwrap());
            let m = number(take("m"));
            stages::classify_with_sor(k as usize, m, class as u8, &filter)
        }
        "classify_with_ipf" => {
            let [n, class] = ["n", "class"].map(|key| take(key).as_u64().unwrap());
            let radius = number(take("radius"));
            stages::classify_with_ipf(radius, n as usize, class as u8, &filter)
        }
        "svd" => {
            let (k, r) = (take("k").as_u64().unwrap(), number(take("r")));
            let features = string(take("features")).to_owned();
            stages::geometry_features(
                k as usize,
                r,
                &features,
                boolean(take("always_up")),
                &filter,
            )
        }
        "neighborhood_metrics" => {
            let (k, r) = (take("k").as_u64().unwrap(), number(take("r")));
            let metrics = texts(take("metrics"));
            let connect = string(take("connect"));
            stages::neighborhood_metrics(connect, &metrics, k as usize, r, &filter, output)
        }
        other => panic!("{other}"),
    };
    assert_eq!(keys, [""; 0], "{name}");
    made.unwrap_or_else(|e| panic!("{e}")).with_uid(uid)
}

/// The constructors take the arguments of lasR's (EN-3), and what they make is
/// what the reader reads in the JSON that lasR's wrote of them: every value of
/// every stage of the corpus is where it belongs.
#[test]
fn constructors_make_what_the_reader_reads() {
    let mut seen = std::collections::BTreeSet::new();
    for (name, file) in cases() {
        // Those written by hand leave out keys that lasR always writes.
        if name.starts_with("hw_") || fuzz_pipeline::refused(&name) {
            continue;
        }
        println!("{name}");
        let json = load(&file);
        let (catalog, elements) = json["pipeline"].as_array().unwrap().split_first().unwrap();
        assert_eq!(catalog["algoname"], "build_catalog");
        let processing = &json["processing"];
        let locations = texts(&catalog["files"]);
        let ncores = numbers(&processing["ncores"]);
        let ncores = match string(&processing["strategy"]) {
            "nested" => ncores[0] * ncores[1],
            "sequential" => 1.0,
            _ => ncores[0],
        };
        let file = |key: &str| Some(string(&processing[key])).filter(|f| !f.is_empty());
        let noprocess = catalog["noprocess"].as_array();
        let made = Pipeline::new(
            CatalogOptions {
                files: locations
                    .iter()
                    .map(|l| Location::parse(l).unwrap())
                    .collect(),
                buffer: number(&catalog["buffer"]),
                chunk: number(&catalog["chunk"]),
                noprocess: noprocess.map(|n| n.iter().map(boolean).collect()),
                independent_files: boolean(&catalog["independent_files"]),
            },
            Options {
                ncores: NonZeroUsize::new(ncores as usize),
                progress: boolean(&processing["progress"]),
                verbose: boolean(&processing["verbose"]),
                progress_file: file("progress_file").map(Into::into),
                log_file: file("log_file").map(Into::into),
                profile_file: file("profile_file").map(Into::into),
                ..Options::default()
            },
            elements.iter().map(construct).collect(),
        );
        let (found, made) = (read(&json).unwrap().pipeline, made.unwrap());
        assert_eq!(found.catalog(), made.catalog(), "{name}");
        assert_eq!(found.options(), made.options(), "{name}");
        assert_eq!(found.stages(), made.stages(), "{name}");
        // The place of the first stage, 2 here and 1 there, is not compared.
        assert_eq!(found, made, "{name}");
        assert_ne!(found.stage_name(0), made.stage_name(0), "{name}");
        seen.extend(elements.iter().map(|e| string(&e["algoname"]).to_owned()));
    }
    // Every stage of phase 2 but the names that lasR's builders never write, seventeen of
    // phase 3, five of phase 4 and `write_lax`.
    assert_eq!(seen.len(), 38, "{seen:?}");
}

/// `rotation` is read and changes nothing, as in lasR: told once, where it would turn.
#[test]
fn a_rotation_of_the_seed_cells_is_told_of() {
    for (rotation, told) in [(json!(30), 1), (json!(0), 0), (json!(null), 0)] {
        let mut stage = json!({"algoname": "classify_with_ptd", "rotation": rotation});
        if rotation.is_null() {
            stage.as_object_mut().unwrap().remove("rotation");
        }
        let text = json!({"processing": {"files": ["a.las"]},
            "pipeline": [{"algoname": "reader"}, stage]});
        let warnings = read(&text).unwrap().warnings;
        let warnings: Vec<String> = warnings.iter().map(ToString::to_string).collect();
        assert_eq!(warnings.len(), told, "{warnings:?}");
        assert!(
            warnings
                .iter()
                .all(|w| w.contains("rotation") && w.contains("not turned"))
        );
    }
}

/// What `classify_with_ptd` is without its keys, as the engine of lasR has it, and with
/// all of them, in single precision; the constructor makes the same.
#[test]
fn a_densification_is_read_as_lasr_reads_it() {
    let of = |stage: Value| {
        let document = json!({"pipeline": [{"algoname": "reader"}, stage],
                              "processing": {"files": ["a.las"]}});
        read(&document).unwrap().pipeline.stages()[1].clone()
    };
    let made = stages::classify_with_ptd(Densification::default(), 2, &[]).unwrap();
    let bare = of(json!({"algoname": "classify_with_ptd"}));
    assert_eq!(bare, made.with_uid("stage-2"));
    let Operation::ClassifyWithPtd {
        parameters,
        ring,
        class,
    } = bare.operation()
    else {
        panic!()
    };
    let of_lasr = [
        parameters.distance,
        parameters.angle,
        parameters.res,
        parameters.spacing,
    ];
    assert_eq!(of_lasr, [1.0, 30.0, 50.0, 0.25]);
    assert_eq!((parameters.buffer, parameters.max_iter), (30.0, 50));
    assert_eq!((*ring, *class), (None, 2));

    let every = of(
        json!({"algoname": "classify_with_ptd", "distance": 0.8, "angle": 12.1,
                          "res": 25, "spacing": 0.1, "max_iter": 0, "class": 0,
                          "filter": "Z > 1", "buffer_size": 0.3}),
    );
    let densification = Densification {
        distance: 0.8,
        angle: 12.1,
        res: 25.0,
        spacing: 0.1,
        max_iter: 0,
        ..Densification::default()
    };
    let made = stages::classify_with_ptd(densification, 0, &["Z > 1"]).unwrap();
    let Operation::ClassifyWithPtd {
        parameters,
        ring,
        class,
    } = every.operation()
    else {
        panic!()
    };
    assert_eq!(parameters.distance, f64::from(0.8_f32));
    assert_eq!((*ring, *class), (Some(f64::from(0.3_f32)), 0));
    let Operation::ClassifyWithPtd {
        parameters: same, ..
    } = made.operation()
    else {
        panic!()
    };
    assert_eq!(parameters, same);
    assert_eq!(every.filter(), made.filter());
}

/// The stages of a pipeline written by hand.
fn handwritten(name: &str) -> Document {
    let file = path(&format!("tests/corpus/handwritten/{name}.json"));
    read(&load(&file)).unwrap()
}

/// A key that is absent takes the default of lasR's `set_parameters` (EN-4).
#[test]
fn absent_keys_take_the_defaults_of_lasr() {
    let last = |name: &str| handwritten(name).pipeline.stages().last().unwrap().clone();
    let summarise = stages::summarise(2.0, 50.0, &[], &[]).unwrap();
    let uid = |stage: Stage| stage.with_uid("stage-3");

    let minimal = handwritten("hw_minimal_keys").pipeline;
    let files = vec![Location::parse("@TESTDATA@/lasr/Example.las").unwrap()];
    assert_eq!(*minimal.catalog(), CatalogOptions::new(files));
    assert_eq!(*minimal.options(), Options::default());
    assert_eq!(minimal.options().ncores, NonZeroUsize::new(1));
    assert!(minimal.options().progress);
    let reader = stages::reader_coverage(&[], None).unwrap();
    assert_eq!(
        minimal.stages(),
        [reader.with_uid("stage-1"), summarise.with_uid("stage-2")]
    );
    for alias in ["hw_reader_las_alias", "hw_build_catalog_type"] {
        let stages = handwritten(alias).pipeline.stages().to_vec();
        let same = |(a, b): (&Stage, &Stage)| a.operation() == b.operation();
        assert!(stages.iter().zip(minimal.stages()).all(same) && stages.len() == 2);
    }

    let raster = "@OUT@/topo_defaults.tif";
    let raster = stages::rasterize(5.0, 5.0, &["max", "z_mean"], &[], raster, None);
    assert_eq!(last("hw_defaults_rasterize"), uid(raster.unwrap()));
    let las = stages::write_las("@OUT@/example_defaults.las", &[], false, None, None);
    assert_eq!(last("hw_defaults_write_las"), uid(las.unwrap()));

    let second = |name: &str| handwritten(name).pipeline.stages()[1].clone();
    let edit = stages::edit_attribute(&["Z > 820"], "Classification", 0.0);
    assert_eq!(second("hw_edit_attribute_defaults"), uid(edit.unwrap()));
    let keep = stages::keep_attributes(&["Intensity"]);
    assert_eq!(second("hw_keep_attributes_algoname"), uid(keep.unwrap()));
    let crs = stages::set_crs_epsg(2949);
    assert_eq!(second("hw_set_crs_epsg_only"), uid(crs.unwrap()));
    let string = stages::summarise(2.0, 50.0, &[], &["Classification == 2"]);
    assert_eq!(second("hw_filter_as_string"), uid(string.unwrap()));
    // lasR's constructor refuses it, and its parser does not.
    let every = second("hw_delete_points_no_condition");
    assert_eq!(*every.operation(), Operation::DeletePoints);
    assert!(every.filter().is_empty());
    assert!(stages::delete_points(&[]).is_err());

    // Those of phase 3 have no such case.
    let of = |stage: Value| {
        let document = json!({"pipeline": [{"algoname": "reader"}, stage],
                              "processing": {"files": ["a.las"]}});
        read(&document).unwrap().pipeline.stages()[1].clone()
    };
    let second = |stage: Stage| stage.with_uid("stage-2");
    for (stage, made) in [
        (
            json!({"algoname": "sampling_voxel", "res": 3}),
            stages::sampling_voxel(3.0, &[], 10_000),
        ),
        (
            json!({"algoname": "sampling_pixel", "res": 3}),
            stages::sampling_pixel(3.0, &[], PixelMethod::Random, "Z", 10_000),
        ),
        (
            json!({"algoname": "sampling_poisson", "distance": 3}),
            stages::sampling_poisson(3.0, &[], 10_000),
        ),
        // The highest, though lasR's function takes the lowest.
        (
            json!({"algoname": "filter_grid", "res": 3}),
            stages::filter_with_grid(3.0, Extreme::Highest, &[]),
        ),
        (
            json!({"algoname": "filter_grid", "res": 3, "operator": ""}),
            stages::filter_with_grid(3.0, Extreme::Highest, &[]),
        ),
        (
            json!({"algoname": "classify_with_ivf", "force_map": true}),
            stages::classify_with_ivf(&[5.0], 6, 18, &[]),
        ),
        (
            json!({"algoname": "classify_with_ivf", "res": 2, "res_y": 3}),
            stages::classify_with_ivf(&[2.0, 3.0, 2.0], 6, 18, &[]),
        ),
        (json!({"algoname": "sort"}), stages::sort_points(true)),
        (
            json!({"algoname": "write_lax"}),
            stages::write_lax(false, false),
        ),
        (
            json!({"algoname": "write_vpc", "output": "a.vpc", "use_gpstime": true}),
            stages::write_vpc("a.vpc", false, true),
        ),
    ] {
        assert_eq!(of(stage.clone()), second(made.unwrap()), "{stage}");
    }
    let cloth = stages::classify_with_csf(Cloth::default(), 2, &[]).unwrap();
    assert_eq!(
        of(json!({"algoname": "classify_with_csf"})),
        cloth.with_uid("stage-2")
    );
    let every = json!({"algoname": "classify_with_csf", "slope_smooth": true, "class": 7,
                       "class_threshold": 0, "cloth_resolution": 0.1, "rigidness": 3,
                       "iterations": 0, "time_step": 1e-3, "filter": "Z > 1"});
    let cloth = Cloth {
        slope_smooth: true,
        class_threshold: 0.0,
        cloth_resolution: 0.1,
        rigidness: 3,
        iterations: 0,
        time_step: 1e-3,
    };
    let cloth = stages::classify_with_csf(cloth, 7, &["Z > 1"]).unwrap();
    assert_eq!(of(every), cloth.with_uid("stage-2"));
    // Those that classify noise have no such case.
    for (name, made) in [
        (
            "classify_with_sor",
            stages::classify_with_sor(10, 3.0, 18, &[]),
        ),
        (
            "classify_with_ipf",
            stages::classify_with_ipf(1.0, 0, 18, &[]),
        ),
    ] {
        let stages = json!([{"algoname": "build_catalog", "files": ["a.las"]},
                            {"algoname": "reader"}, {"algoname": name}]);
        let read = read(&json!({"pipeline": stages})).unwrap().pipeline;
        assert_eq!(read.stages()[1], uid(made.unwrap()));
    }

    let both = handwritten("hw_reader_circles_and_rectangles").pipeline;
    let Operation::Reader(queries) = both.stages()[0].operation() else {
        panic!()
    };
    let kinds: Vec<bool> = queries
        .iter()
        .map(|q| matches!(q, Query::Circle { .. }))
        .collect();
    assert_eq!(kinds, [true, true, false, false]);
}

/// What the constructors take that the JSON of lasR does not show.
#[test]
fn constructors_check_their_arguments() {
    let reader = stages::reader_circles(&[1.0, 2.0], &[3.0, 4.0], &[5.0], &["Z > 1"], Some(3));
    let reader = reader.unwrap();
    let circle = |x, y| Query::Circle { x, y, radius: 5.0 };
    assert_eq!(
        *reader.operation(),
        Operation::Reader(vec![circle(1.0, 3.0), circle(2.0, 4.0)].into())
    );
    assert_eq!(reader.filter().texts(), ["Z > 1", "-depth 3"]);
    assert_eq!(reader.uid(), None);
    let stop = stages::stop_if_chunk_id_below(3).unwrap();
    assert_eq!(
        *stop.operation(),
        Operation::StopIf(StopCondition::ChunkIdBelow(3))
    );

    let nan = f64::NAN;
    let steep = Densification {
        angle: nan,
        ..Densification::default()
    };
    for (made, expected) in [
        (stages::classify_with_ptd(steep, 2, &[]), "`angle`"),
        (
            stages::reader_circles(&[], &[], &[1.0], &[], None),
            "no query",
        ),
        (
            stages::reader_circles(&[1.0], &[], &[1.0], &[], None),
            "differ in length",
        ),
        (
            stages::reader_circles(&[1.0], &[1.0], &[], &[], None),
            "neither one radius",
        ),
        (
            stages::reader_circles(&[1.0], &[1.0], &[0.0], &[], None),
            "radius of circle 1",
        ),
        (
            stages::reader_circles(&[nan], &[1.0], &[1.0], &[], None),
            "centre of circle 1",
        ),
        (
            stages::reader_rectangles(&[], &[], &[], &[], &[], None),
            "no query",
        ),
        (
            stages::reader_rectangles(&[0.0], &[], &[], &[], &[], None),
            "differ in length",
        ),
        (
            stages::reader_rectangles(&[2.0], &[0.0], &[1.0], &[1.0], &[], None),
            "'reader'",
        ),
        (stages::stop_if_outside(2.0, 0.0, 1.0, 1.0), "'stop_if'"),
        (
            stages::add_attribute("i32", "A", "", 1.0, 0.0),
            "`data_type` must be",
        ),
        (stages::add_attribute("int", "", "", 1.0, 0.0), "`name`"),
        (
            stages::add_attribute("int", "A", "", 0.0, 0.0),
            "`scale` must be",
        ),
        (
            stages::edit_attribute(&[], "Z", 1.0),
            "editing the coordinates",
        ),
        (stages::edit_attribute(&[], "Intensity", nan), "`value`"),
        (stages::edit_attribute(&[], "", 1.0), "`attribute`"),
        (stages::remove_attribute("y"), "removing the coordinates"),
        (
            stages::remove_attributes(&["Intensity", "X"]),
            "removing the coordinates",
        ),
        (stages::set_crs_epsg(0), "it gives no CRS"),
        (stages::set_crs_wkt(""), "it gives no CRS"),
        (stages::summarise(0.0, 50.0, &[], &[]), "`zwbin`"),
        (stages::summarise(2.0, -1.0, &[], &[]), "`iwbin`"),
        (
            stages::rasterize(0.0, 1.0, &["max"], &[], "", None),
            "`res`",
        ),
        (
            stages::rasterize(nan, 1.0, &["max"], &[], "", None),
            "`res`",
        ),
        (
            stages::rasterize(1.0, nan, &["max"], &[], "", None),
            "`window`",
        ),
        (stages::rasterize(1.0, 1.0, &[], &[], "", None), "`method`"),
        (stages::spikefree(0.0, 1.0, 0.5, &[], ""), "`res`"),
        (
            stages::spikefree(1.0, -1.0, 0.5, &[], ""),
            "`freeze_distance` must be a number of 0 or more",
        ),
        (
            stages::spikefree(1.0, nan, 0.5, &[], ""),
            "`freeze_distance`",
        ),
        (
            stages::spikefree(1.0, 1.0, 0.0, &[], ""),
            "`height_buffer` must be a number above 0",
        ),
        (
            stages::spikefree(1.0, 1.0, 1e-60, &[], ""),
            "`height_buffer` is 0 as a 32-bit number",
        ),
        (stages::sampling_voxel(0.0, &[], 1), "`res`"),
        (
            stages::sampling_pixel(nan, &[], PixelMethod::Max, "Z", 1),
            "`res`",
        ),
        (
            stages::sampling_pixel(1.0, &[], PixelMethod::Max, "", 1),
            "`use_attribute`",
        ),
        (stages::sampling_poisson(-1.0, &[], 1), "`distance`"),
        (
            stages::sampling_poisson(1e-160, &[], 1),
            "`distance` is too small",
        ),
        (
            stages::filter_with_grid(f64::INFINITY, Extreme::Lowest, &[]),
            "`res`",
        ),
        (
            stages::classify_with_ivf(&[1.0, 2.0], 6, 18, &[]),
            "neither one side nor three",
        ),
        (
            stages::classify_with_ivf(&[1.0, 1.0, 0.0], 6, 18, &[]),
            "`res_z`",
        ),
        (
            stages::classify_with_csf(
                Cloth {
                    cloth_resolution: f32::NAN,
                    ..Cloth::default()
                },
                2,
                &[],
            ),
            "`cloth_resolution`",
        ),
        (stages::classify_with_sor(1, 6.0, 18, &[]), "`k`"),
        (stages::classify_with_sor(8, nan, 18, &[]), "`m`"),
        (stages::classify_with_ipf(0.0, 1, 18, &[]), "`radius`"),
        (stages::classify_with_ipf(nan, 1, 18, &[]), "`radius`"),
        (stages::geometry_features(0, 0.0, "n", false, &[]), "`k`"),
        (stages::geometry_features(8, nan, "n", false, &[]), "`r`"),
        (stages::geometry_features(8, -1.0, "n", false, &[]), "`r`"),
        (
            stages::geometry_features(8, 0.0, "nx", false, &[]),
            "letter 'x'",
        ),
        (stages::write_las("", &[], false, None, None), "`output`"),
        (
            stages::write_las("a.copc.laz", &[], false, Some(2), None),
            "has `version` 4",
        ),
        (
            stages::write_copc("a.laz", &[], false, CopcOptions::default()),
            "must end with `.copc.laz`",
        ),
        // LASlib would write text, or LAS bytes into `a.txt` (V226).
        (
            stages::write_las("a.txt", &[], false, None, None),
            "`output` must end with",
        ),
        (
            stages::write_las("o/*", &[], false, None, None),
            "`output` must end with",
        ),
        (
            stages::write_las("a.las", &[], false, Some(5), None),
            "`version` must be",
        ),
        (
            stages::write_las("a.las", &[], false, None, Some(11)),
            "`pdrf` must be",
        ),
    ] {
        let message = made.expect_err(expected).to_string();
        assert!(message.contains(expected), "{message}, not {expected}");
    }
}

/// The extension counts in any case, as for LASlib.
#[test]
fn write_las_writes_las_and_laz() {
    for output in [
        "a.las",
        "A.LAZ",
        "o/*.las",
        "a.copc.las",
        ".las",
        "a.copc.laz",
        "*.COPC.LAZ",
    ] {
        assert!(stages::write_las(output, &[], false, None, None).is_ok());
    }
}

/// The versions of LAS that hold a point format (IO-25).
#[test]
fn versions_and_formats_agree() {
    let oldest = [0, 0, 2, 2, 3, 3, 4, 4, 4, 4, 4];
    for (pdrf, oldest) in (0..).zip(oldest) {
        for version in 0..=4 {
            let made = stages::write_las("a.las", &[], false, Some(version), Some(pdrf));
            assert_eq!(made.is_ok(), version >= oldest, "{pdrf} in 1.{version}");
        }
        assert!(stages::write_las("a.las", &[], false, None, Some(pdrf)).is_ok());
    }
}

/// What [`Pipeline::new`] checks, which no document can hold.
#[test]
fn pipelines_check_their_numbers() {
    let file = || vec![Location::parse("a.las").unwrap()];
    for bad in [f64::INFINITY, f64::NAN, -1.0] {
        for (key, buffer, chunk) in [("buffer", bad, 0.0), ("chunk", 0.0, bad)] {
            let mut catalog = CatalogOptions::new(file());
            (catalog.buffer, catalog.chunk) = (buffer, chunk);
            let reader = stages::reader_coverage(&[], None).unwrap();
            let made = Pipeline::new(catalog, Options::default(), vec![reader]);
            let expected = format!("invalid pipeline: `{key}` must be a number from 0");
            assert_eq!(made.unwrap_err().to_string(), expected);
        }
    }
    for name in ["x", "X", "y", "Y", "z", "Z"] {
        assert!(stages::remove_attribute(name).is_err(), "{name}");
        assert!(stages::edit_attribute(&[], name, 1.0).is_err(), "{name}");
    }
    // Keeping the coordinates is no mistake: they are kept anyway (ST-6).
    let keep = stages::keep_attributes(&["X", "Intensity"]).unwrap();
    let kept = Operation::KeepAttributes(vec!["X".into(), "Intensity".into()]);
    assert_eq!(*keep.operation(), kept);
}
