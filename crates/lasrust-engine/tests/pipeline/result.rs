//! The result of a run (EN-9), against what lasR returned for the corpus
//! (`tests/golden/*/result.json`).

use std::collections::BTreeMap;

use lasrust_engine::pipeline::Operation;
use lasrust_engine::result::{StageResult, Summary, to_json};
use serde_json::Value;

use super::{cases, load, path, read, schema};

/// The golden results: the name of the case and the text.
fn golden() -> Vec<(String, String)> {
    let found: Vec<_> = cases()
        .into_iter()
        .filter_map(|(name, _)| {
            let file = path(&format!("tests/golden/{name}/result.json"));
            // A checkout on Windows may have other line ends.
            let text = std::fs::read_to_string(file).ok()?.replace("\r\n", "\n");
            Some((name, text))
        })
        .collect();
    let index = load(&path("tests/corpus/index.json"));
    let cases = index["cases"].as_array().unwrap().iter();
    let golden = cases.filter(|case| case["golden"] == true).count();
    assert_eq!(found.len(), golden, "the golden files");
    found
}

fn count(value: &Value) -> u64 {
    value.as_u64().expect("a count")
}

/// The result of a stage with the values of the golden file. The densities
/// are left out: the writer computes them.
fn typed(element: &Value) -> StageResult {
    if let Some(rows) = element.as_array() {
        let row = |row: usize| std::array::from_fn(|at| rows[row][at].as_f64().unwrap());
        return StageResult::Matrix(std::array::from_fn(row));
    }
    let element = element.as_object().unwrap();
    assert_eq!(element.len(), 1);
    let (key, value) = element.iter().next().unwrap();
    let files = || {
        let files = value.as_array().unwrap().iter();
        files.map(|f| f.as_str().unwrap().to_owned()).collect()
    };
    match key.as_str() {
        "write_las" => StageResult::WriteLas(files()),
        "rasterize" => StageResult::Rasterize(files()),
        "spikefree" => StageResult::Spikefree(files()),
        "focal" => StageResult::Focal(files()),
        "pit_fill" => StageResult::PitFill(files()),
        "region_growing" => StageResult::RegionGrowing(files()),
        "random_walker" => StageResult::RandomWalker(files()),
        "multichm" => StageResult::Vectors {
            key: "multichm",
            files: files(),
        },
        "local_maximum" => StageResult::Vectors {
            key: "local_maximum",
            files: files(),
        },
        "hulls" => StageResult::Vectors {
            key: "hulls",
            files: files(),
        },
        "triangulate" => StageResult::Vectors {
            key: "triangulate",
            files: files(),
        },
        "neighborhood_metrics" => StageResult::Vectors {
            key: "neighborhood_metrics",
            files: files(),
        },
        "summary" => {
            let pairs = |key: &str| {
                let pairs = value[key].as_array().unwrap().iter();
                let pair = |p: &Value| (p[0].as_i64().unwrap(), count(&p[1]));
                pairs.map(pair).collect::<BTreeMap<_, _>>()
            };
            let bins = |key: &str| {
                let bins = value[key].as_array().unwrap().iter();
                let bin = |b: &Value| (b["bin"].as_i64().unwrap(), count(&b["count"]));
                bins.map(bin).collect::<BTreeMap<_, _>>()
            };
            let metrics = value["metrics"].as_object().into_iter().flatten();
            // Each value is that of an `f32`: nothing is lost here.
            let metric = |v: &Value| v.as_f64().map(|v| v as f32);
            StageResult::Summary(Summary {
                npoints: count(&value["npoints"]),
                nsingle: count(&value["nsingle"]),
                nwithheld: count(&value["nwithheld"]),
                nsynthetic: count(&value["nsynthetic"]),
                npoints_per_return: pairs("npoints_per_return"),
                npoints_per_class: pairs("npoints_per_class"),
                z_histogram: bins("z_histogram"),
                i_histogram: bins("i_histogram"),
                wkt: value["crs"]["wkt"].as_str().unwrap().to_owned(),
                epsg: u32::try_from(count(&value["crs"]["epsg"])).unwrap(),
                area: value["area"].as_f64().unwrap(),
                metrics: metrics
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            v.as_array().unwrap().iter().map(metric).collect(),
                        )
                    })
                    .collect(),
            })
        }
        other => panic!("{other}"),
    }
}

/// The text written from typed values is the one the driver of the reference
/// wrote, byte for byte, the densities computed again.
#[test]
fn the_text_is_that_of_the_golden_files() {
    let (mut seen, mut matrices) = ([0; 3], 0);
    for (name, text) in golden() {
        if super::fuzz_pipeline::waits(&name) {
            continue;
        }
        let json: Value = serde_json::from_str(&text).unwrap();
        let results: Vec<StageResult> = json.as_array().unwrap().iter().map(typed).collect();
        for result in &results {
            if matches!(result, StageResult::Matrix(_)) {
                matrices += 1;
                continue;
            }
            seen[match result {
                StageResult::Summary(_) => 0,
                StageResult::WriteLas(_) => 1,
                _ => 2,
            }] += 1;
        }
        let made = to_json(&results);
        for (found, expected) in made.lines().zip(text.lines()) {
            assert_eq!(found, expected, "{name}");
        }
        assert_eq!(made, text, "{name}");
    }
    assert!(seen.iter().all(|&n| n >= 40), "{seen:?}");
    assert_eq!(matrices, 3);
}

/// The elements of a golden result are those of the stages of its pipeline
/// that return something, in order.
#[test]
fn stages_return_the_elements_of_the_golden_files() {
    for (name, file) in cases() {
        let golden = path(&format!("tests/golden/{name}/result.json"));
        if !golden.exists() || super::fuzz_pipeline::refused(&name) {
            continue;
        }
        let found: Vec<String> = load(&golden)
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|e| match e.as_object() {
                Some(element) => element.keys().cloned().collect(),
                None => vec!["a matrix".to_owned()],
            })
            .collect();
        let pipeline = read(&load(&file)).unwrap().pipeline;
        let expected: Vec<&str> = pipeline
            .stages()
            .iter()
            .filter_map(|stage| match stage.operation() {
                Operation::Summarise { .. } => Some("summary"),
                Operation::WriteLas { .. } => Some("write_las"),
                Operation::LoadMatrix { .. } => Some("a matrix"),
                Operation::NeighborhoodMetrics { .. } if stage.output().is_some() => {
                    Some("neighborhood_metrics")
                }
                Operation::Rasterize { .. } | Operation::RasterizeTriangulation { .. }
                    if stage.output().is_some() =>
                {
                    Some("rasterize")
                }
                Operation::Spikefree { .. } if stage.output().is_some() => Some("spikefree"),
                Operation::Focal { .. } if stage.output().is_some() => Some("focal"),
                Operation::PitFill { .. } if stage.output().is_some() => Some("pit_fill"),
                Operation::Triangulate { .. } if stage.output().is_some() => Some("triangulate"),
                Operation::Hulls if stage.output().is_some() => Some("hulls"),
                Operation::LocalMaximum { .. } if stage.output().is_some() => Some("local_maximum"),
                Operation::RegionGrowing { .. } if stage.output().is_some() => {
                    Some("region_growing")
                }
                _ => None,
            })
            .collect();
        assert_eq!(found, expected, "{name}");
    }
}

#[test]
fn results_without_values() {
    assert_eq!(to_json(&[]), "[]\n");
    // lasR gives a writer that wrote no file no element (`Stage.cpp`).
    let nothing = [
        StageResult::WriteLas(Vec::new()),
        StageResult::Rasterize(Vec::new()),
        StageResult::Spikefree(Vec::new()),
        StageResult::Focal(Vec::new()),
        StageResult::PitFill(Vec::new()),
    ];
    assert_eq!(to_json(&nothing), "[]\n");

    // Metrics of a run in which no chunk counts: each has its array (V148).
    let none = to_json(&[StageResult::Summary(Summary {
        metrics: [("z_max".to_owned(), Vec::new())].into(),
        ..Summary::default()
    })]);
    assert!(none.contains("\"z_max\": []"), "{none}");

    // No point, no area: densities of 0, and no `metrics`.
    let empty = to_json(&[StageResult::Summary(Summary::default())]);
    let json: Value = serde_json::from_str(&empty).unwrap();
    assert_eq!(json[0]["summary"]["density"].to_string(), "0.0");
    assert_eq!(json[0]["summary"]["pulse_density"].to_string(), "0.0");
    assert_eq!(json[0]["summary"].get("metrics"), None);
    assert!(empty.contains("\"z_histogram\": []"), "{empty}");
}

/// What JSON has no number for is `null`, and a name is escaped.
#[test]
fn values_that_json_cannot_hold() {
    let metrics = [(
        "a\"\n\u{e9}".to_owned(),
        vec![Some(f32::NAN), None, Some(0.1)],
    )];
    let summary = Summary {
        area: f64::INFINITY,
        npoints: u64::MAX,
        metrics: metrics.into(),
        ..Summary::default()
    };
    let text = to_json(&[StageResult::Summary(summary)]);
    let json: Value = serde_json::from_str(&text).unwrap();
    let summary = &json[0]["summary"];
    assert_eq!(summary["area"], Value::Null);
    assert_eq!(summary["npoints"], u64::MAX);
    assert_eq!(
        summary["metrics"]["a\"\n\u{e9}"].to_string(),
        "[null,null,0.10000000149011612]"
    );
}

/// The JSON pointers to the members of the objects in a result: in each of its elements,
/// but of an array within them only in the first.
fn members(value: &Value, at: &str, found: &mut Vec<String>) {
    match value {
        Value::Object(members_of) => {
            for (key, member) in members_of {
                let at = format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"));
                found.push(at.clone());
                members(member, &at, found);
            }
        }
        Value::Array(elements) => {
            let of_all = if at.is_empty() { elements.len() } else { 1 };
            for (i, element) in elements.iter().take(of_all).enumerate() {
                members(element, &format!("{at}/{i}"), found);
            }
        }
        _ => {}
    }
}

/// What lasR returned for the corpus has the documented shape, and with a key taken
/// away, renamed or of another type it has not.
#[test]
fn golden_results_are_as_the_schema_says() {
    let schema = schema::schema("result");
    let mut keys = std::collections::BTreeSet::new();
    for (_, text) in golden() {
        let result: Value = serde_json::from_str(&text).unwrap();
        schema::assert_valid("result", &result);
        let mut paths = Vec::new();
        members(&result, "", &mut paths);
        for path in paths {
            let (parent, key) = path.rsplit_once('/').unwrap();
            // The names of the metrics are the user's.
            if !parent.ends_with("/metrics") && keys.insert(key.to_owned()) {
                spoilt(&schema, &result, parent, key);
            }
        }
    }
    assert!(keys.len() >= 28, "{keys:?}");
    let count = "/0/summary/npoints_per_class/0/1";
    let mut results =
        (golden().into_iter()).map(|(_, text)| serde_json::from_str::<Value>(&text).unwrap());
    let mut result = results
        .find(|result| result.pointer(count).is_some())
        .unwrap();
    *result.pointer_mut(count).unwrap() = (-1).into();
    assert!(!schema::errors(&schema, &result).is_empty());
}

/// Takes a key away, renames it and gives it another type, each of which the schema
/// must refuse, but for the one key that need not be there.
fn spoilt(schema: &Value, valid: &Value, parent: &str, key: &str) {
    for how in ["taken away", "renamed", "of another type"] {
        let mut wrong = valid.clone();
        let members = wrong.pointer_mut(parent).unwrap().as_object_mut().unwrap();
        let old = members.remove(key).unwrap();
        match how {
            "renamed" => drop(members.insert(format!("{key}_"), old)),
            "of another type" => drop(members.insert(key.to_owned(), Value::Bool(false))),
            _ => {}
        }
        // A summary without metrics has no such key.
        let is_valid = (key, how) == ("metrics", "taken away");
        let found = schema::errors(schema, &wrong);
        assert_eq!(found.is_empty(), is_valid, "{parent}/{key} {how}");
    }
}
