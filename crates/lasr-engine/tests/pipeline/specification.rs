//! What the reader supports, refuses and reads, against the tables of the
//! specification: section 8 (EN-8), EN-6 and appendix B.

use serde_json::{Value, json};

use super::{document, path, read, refusal, warnings};

pub(super) fn specification() -> String {
    std::fs::read_to_string(path("docs/spec.md")).unwrap()
}

/// The rows of the tables between two texts, without their headers.
pub(super) fn rows<'a>(text: &'a str, start: &str, end: &str) -> Vec<Vec<&'a str>> {
    let from = text.find(start).unwrap_or_else(|| panic!("{start}"));
    let text = &text[from..];
    let text = &text[..text[1..].find(end).unwrap_or_else(|| panic!("{end}"))];
    let rows: Vec<&str> = text.lines().filter(|line| line.starts_with('|')).collect();
    let mut found = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let next = rows.get(i + 1).unwrap_or(&"");
        if !row.starts_with("|---") && !next.starts_with("|---") {
            let row = row.trim().trim_matches('|');
            found.push(row.split('|').map(str::trim).collect());
        }
    }
    found
}

/// The texts between backticks.
pub(super) fn ticks(cell: &str) -> Vec<&str> {
    cell.split('`').skip(1).step_by(2).collect()
}

/// The stages of the phases after 2 that are read.
pub(super) const OF_LATER: [&str; 24] = [
    "write_cog",
    "hulls",
    "local_maximum",
    "region_growing",
    "svd",
    "load_raster",
    "classify_with_csf",
    "classify_with_ptd",
    "focal",
    "load_matrix",
    "pit_fill",
    "spikefree",
    "transform_with",
    "triangulate",
    "classify_with_sor",
    "classify_with_ipf",
    "classify_with_ivf",
    "filter_grid",
    "sampling_voxel",
    "sampling_pixel",
    "sampling_poisson",
    "sort",
    "rasterize",
    "neighborhood_metrics",
];

/// The least that a stage needs, of those that are read.
pub(super) fn least(algoname: &str) -> Value {
    let mut stage = match algoname {
        "build_catalog" => json!({"files": ["a.las"]}),
        "edit_attribute" => json!({"attribute": "Intensity"}),
        "add_attribute" => json!({"data_type": "int", "name": "A", "description": "d"}),
        "remove_attribute" => json!({"name": "Intensity"}),
        "remove_attributes" => json!({"names": ["Intensity"]}),
        "keep_attributes" => json!({"keep": ["Intensity"]}),
        "set_crs" => json!({"epsg": 26917}),
        "stop_if" => json!({"condition": "chunk_id_below", "index": 1}),
        "rasterize" => json!({"res": 1, "method": "max"}),
        "write_las" => json!({"output": "a.las"}),
        "sampling_voxel" | "sampling_pixel" | "filter_grid" => json!({"res": 1}),
        "sampling_poisson" => json!({"distance": 1}),
        "load_raster" => json!({"file": "a.tif"}),
        "svd" => json!({"k": 8}),
        "neighborhood_metrics" => json!({"k": 8, "metrics": ["count"]}),
        "load_matrix" => {
            json!({"matrix": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]})
        }
        "transform_with" | "pit_fill" => json!({"connect": "m"}),
        "local_maximum" => json!({"ws": 5}),
        "region_growing" => json!({"connect1": "r", "connect2": "t"}),
        "triangulate" => json!({"max_edge": 0, "use_attribute": "Z"}),
        "focal" => json!({"connect": "m", "size": 3}),
        "write_cog" => json!({"connect": "m", "output": "a.tif"}),
        _ => json!({}),
    };
    stage["algoname"] = algoname.into();
    stage
}

/// A pipeline that holds this stage once, after a reader unless it is one.
pub(super) fn with(stage: Value) -> Value {
    match stage["algoname"].as_str().unwrap() {
        "build_catalog" => json!({"pipeline": [stage, {"algoname": "reader"}]}),
        "reader" | "reader_las" => document(json!([stage])),
        name @ ("transform_with" | "write_cog") => {
            let maker = match name {
                "write_cog" => "rasterize",
                _ => "load_matrix",
            };
            let mut maker = least(maker);
            maker["uid"] = "m".into();
            document(json!([{"algoname": "reader"}, maker, stage]))
        }
        "region_growing" => {
            let of = |algoname, uid: &str| {
                let mut stage = least(algoname);
                stage["uid"] = uid.into();
                stage
            };
            let (raster, trees) = (of("rasterize", "r"), of("local_maximum", "t"));
            document(json!([{"algoname": "reader"}, raster, trees, stage]))
        }
        "neighborhood_metrics" => {
            let (mut trees, mut stage) = (least("local_maximum"), stage);
            trees["uid"] = "t".into();
            stage["connect"] = "t".into();
            document(json!([{"algoname": "reader"}, trees, stage]))
        }
        "rasterize" if stage.get("connect").is_some() => {
            let mut triangulate = least("triangulate");
            triangulate["uid"] = "t".into();
            document(json!([{"algoname": "reader"}, triangulate, stage]))
        }
        "focal" | "pit_fill" => {
            let mut raster = least("rasterize");
            raster["uid"] = "m".into();
            document(json!([{"algoname": "reader"}, raster, stage]))
        }
        _ => document(json!([{"algoname": "reader"}, stage])),
    }
}

/// Every stage of the table of section 8 is read, or refused with a message
/// that names it and says whether it is planned (EN-8).
#[test]
fn every_stage_of_the_catalogue_has_its_outcome() {
    let text = specification();
    let rows = rows(&text, "## 8. Stage catalogue", "### 8.1");
    let (mut supported, mut refused) = (0, Vec::new());
    for row in &rows {
        let (cell, phase, notes) = (row[0], row[2], row[3]);
        // The stage, and what of it the row is about.
        let (names, form) = match cell.split_once(" with ") {
            Some((names, _)) if names == "`rasterize`" => {
                (ticks(names), json!({"connect": "t", "res": 1}))
            }
            Some((names, _)) => {
                assert_eq!(cell, "`write_las` with `.copc.laz`");
                (ticks(names), json!({"output": "a.copc.laz"}))
            }
            None => {
                let names = cell.split(" without ").next().unwrap();
                (ticks(names), json!({}))
            }
        };
        for name in names {
            // A `write_las` of phase 5 is one to a COPC file.
            let is_copc = form["output"] == "a.copc.laz";
            if phase == "2" || OF_LATER.contains(&name) || is_copc {
                if cell == "`rasterize` with `connect`" {
                    let mut stage = form.clone();
                    stage["algoname"] = name.into();
                    read(&with(stage)).unwrap_or_else(|e| panic!("{e}"));
                } else if name != "build_catalog" {
                    let mut stage = least(name);
                    if is_copc {
                        stage["output"] = form["output"].clone();
                    }
                    read(&with(stage)).unwrap_or_else(|e| panic!("{e}"));
                }
                supported += 1;
                continue;
            }
            let mut stage = form.clone();
            stage["algoname"] = name.into();
            // Whatever else the stage holds, and wherever it is.
            stage["res"] = json!({});
            let message = refusal(&with(stage));
            let expected = match phase {
                "Deferred" => "is not supported: it is deferred to a later version (".to_owned(),
                "Not planned" => "is not supported and not planned: ".to_owned(),
                phase if notes == "Optional" => {
                    format!("is not supported: it is optional in phase {phase} of lasr-rs")
                }
                phase => {
                    assert!(phase.parse::<u8>().is_ok(), "{phase}");
                    format!("is not supported yet: it is planned for phase {phase} of lasr-rs")
                }
            };
            assert!(
                message.starts_with(&format!("stage 2, '{name}' ")),
                "{message}"
            );
            assert!(message.contains(&expected), "{message}, not {expected}");
            refused.push(name.to_owned());
        }
    }
    assert_eq!(
        supported, 43,
        "of phase 2, eighteen of phase 3, five of phase 4 and two of phase 5"
    );
    assert_eq!(refused.len(), 6, "{refused:?}");

    // Every other name that lasR's parser knows (`Engine::parse`, with the
    // stages of R) is in the table.
    for name in [
        "write_vpc",
        "write_pcd",
        "write_lax",
        "aggregate",
        "callback",
        "xptr",
    ] {
        assert!(refused.iter().any(|r| r == name), "{name}");
    }
}

#[test]
fn what_the_messages_of_unsupported_stages_say() {
    let refused = |stage: Value| refusal(&with(stage));
    assert_eq!(
        refused(json!({"algoname": "write_lax"})),
        "stage 2, 'write_lax' is not supported yet: it is planned for phase 5 of lasr-rs"
    );
    for (key, value) in [
        ("window", json!(2)),
        ("method", json!(["max"])),
        ("default_value", json!(0)),
        ("filter", json!(["Z > 1"])),
    ] {
        let mut stage = json!({"algoname": "rasterize", "connect": "t", "res": 1});
        stage[key] = value;
        let message = refused(stage);
        assert!(message.starts_with("stage 3, 'rasterize': "), "{message}");
        assert!(message.contains(&format!("`{key}`")), "{message}");
        assert!(!message.contains("change every point"), "{message}");
    }
    assert_eq!(
        refused(json!({"algoname": "write_vpc"})),
        "stage 2, 'write_vpc' is not supported: it is deferred to a later version (it needs the \
         footprints of the files in WGS 84)"
    );
    assert_eq!(
        refused(json!({"algoname": "callback"})),
        "stage 2, 'callback' is not supported and not planned: it runs R or Python code"
    );
    for kind in ["dataframe", "externalptr"] {
        assert_eq!(
            refused(json!({"algoname": "build_catalog", "type": kind})),
            "stage 1, 'build_catalog' of a `type` other than `files` is not supported and not \
             planned: it reads an object of R"
        );
    }
    assert_eq!(
        refused(json!({"algoname": "summarize"})),
        "stage 2, 'summarize' is not a stage of lasR"
    );
    // Before the reader that it has not, and before anything of a later one.
    assert!(refusal(&document(json!([{"algoname": "write_lax"}]))).contains("phase 5"));
}

/// The keys of the table of appendix B, and those that every stage has, are
/// read as the shapes that appendix B gives them; any other is a warning.
#[test]
fn every_key_of_appendix_b_is_read_in_its_shape() {
    let text = specification();
    let shapes = rows(&text, "\nValue shapes.", "## Appendix C.");
    let shape_of = |stage: &str, key: &str| -> String {
        let mut found = None;
        for row in &shapes {
            let (stages, keys) = match row[0].split_once("`: ") {
                Some((stages, keys)) => (ticks(stages), keys),
                None => (Vec::new(), row[0]),
            };
            let scoped = stages.contains(&stage);
            if ticks(keys).contains(&key) && (scoped || stages.is_empty() && found.is_none()) {
                found = Some(row[1].split('.').next().unwrap().to_owned());
            }
        }
        let shape = found.unwrap_or_else(|| panic!("no shape for `{stage}`.`{key}`"));
        shape.replace(", or string", "")
    };
    let phase2 = [
        "build_catalog",
        "reader",
        "info",
        "summarise",
        "filter",
        "edit_attribute",
        "add_attribute",
        "remove_attribute",
        "remove_attributes",
        "keep_attributes",
        "add_rgb",
        "remove_rgb",
        "set_crs",
        "stop_if",
        "nothing",
        "rasterize",
        "write_las",
    ];
    let mut checked = 0;
    for row in rows(&text, "## Appendix B.", "\nValue shapes.") {
        for stage in ticks(row[0]) {
            if !phase2.contains(&stage) && !OF_LATER.contains(&stage) {
                continue;
            }
            let words = ticks(row[1]).into_iter();
            let mut keys: Vec<&str> = words
                .filter(|w| w.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
                .filter(|w| !matches!(*w, "filter" | "connect" | "keep_attributes"))
                .filter(|w| !matches!(*w, "outside_bbox" | "chunk_id_below" | "remove_attributes"))
                .collect();
            keys.extend(["uid", "output", "filter"]);
            keys.extend(least(stage)["connect"].is_string().then_some("connect"));
            for key in keys {
                let mut one = least(stage);
                if stage == "stop_if" && key.starts_with(['x', 'y']) {
                    one = json!({"algoname": stage, "condition": "outside_bbox",
                        "xmin": 0, "ymin": 0, "xmax": 1, "ymax": 1});
                }
                if stage == "write_las" && key != "output" {
                    // Those of a COPC file are read for one alone.
                    one["output"] = "a.copc.laz".into();
                }
                one[key] = json!({});
                let message = refusal(&with(one));
                let shape = shape_of(stage, key);
                let article = if shape.starts_with(['a', 'i']) {
                    "an"
                } else {
                    "a"
                };
                let expected = format!("`{key}` must be {article} {shape}, and is an object");
                assert!(message.ends_with(&expected), "{message}, not {expected}");
                checked += 1;
            }
            if stage != "build_catalog" {
                let mut one = least(stage);
                one["foo"] = json!({});
                let expected = format!("stage 2, '{stage}': the key 'foo' is unknown");
                let expected = expected.replace("stage 2, 'reader'", "stage 1, 'reader'");
                let expected = match least(stage)["connect"].is_string() {
                    true => expected.replace("stage 2", "stage 3"),
                    false => expected
                        .replace("2, 'region", "4, 'region")
                        .replace("2, 'neighborhood", "3, 'neighborhood"),
                };
                assert!(warnings(&with(one))[0].starts_with(&expected), "{stage}");
            }
        }
    }
    assert!(checked > 110, "{checked}");

    for row in rows(&text, "- **EN-6.**", "- **EN-7.**") {
        for key in ticks(row[0]) {
            let mut one = document(json!([{"algoname": "reader"}]));
            one["processing"][key] = json!({});
            let message = refusal(&one);
            let shape = shape_of("processing", key);
            assert!(message.contains(&format!("`{key}` must be a")), "{message}");
            assert!(message.contains(&shape), "{message}, not {shape}");
        }
    }
}
