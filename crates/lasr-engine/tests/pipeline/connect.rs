//! The connections of a pipeline (EN-1, ST-10): what `connect` may name, found when the
//! document is read, and what a connection asks of the plan.

use lasr_engine::describe::{Loads, describe, describe_with};
use lasr_engine::pipeline::{ConnectKey, Operator, Pipeline, stages};
use serde_json::{Value, json};

use super::specification::least;
use super::{document, read, refusal};

fn raster(uid: &str) -> Value {
    json!({"algoname": "rasterize", "res": 2, "method": "max", "uid": uid})
}

fn matrix(uid: &str) -> Value {
    let mut stage = least("load_matrix");
    stage["uid"] = uid.into();
    stage
}

fn transform(connect: &str) -> Value {
    json!({"algoname": "transform_with", "connect": connect, "uid": "t"})
}

fn after_reader(stages: &[Value]) -> Value {
    let mut all = vec![json!({"algoname": "reader", "uid": "r"})];
    all.extend(stages.iter().cloned());
    document(all.into())
}

fn piped(stages: &[Value]) -> Pipeline {
    let document = after_reader(stages);
    read(&document).unwrap_or_else(|e| panic!("{e}")).pipeline
}

/// EN-1: both stages are named, but for one that is not there.
#[test]
fn a_connection_that_cannot_be_is_refused() {
    let takes = "a raster, a triangulation or a matrix";
    let long = "x".repeat(100);
    for (stages, expected) in [
        (
            vec![transform("m")],
            "stage 2, 'transform_with': `connect` names 'm', and no stage has this `uid`".into(),
        ),
        (
            vec![transform(&long)],
            format!(
                "`connect` names '{}…', and no stage has this `uid`",
                "x".repeat(60)
            ),
        ),
        (
            vec![transform("m"), matrix("m")],
            "stage 2, 'transform_with': `connect` names stage 3, 'load_matrix', which comes \
             after it"
                .into(),
        ),
        (
            vec![transform("t")],
            "stage 2, 'transform_with': `connect` names the stage itself".into(),
        ),
        (
            vec![transform("r")],
            format!(
                "stage 2, 'transform_with': `connect` names stage 1, 'reader', which makes \
                 nothing that it could take: it takes {takes}"
            ),
        ),
        (
            vec![matrix("m"), raster("m"), transform("m")],
            "stage 4, 'transform_with': `connect` names 'm', the `uid` of several stages, stage \
             2, 'load_matrix' the first"
                .into(),
        ),
        (
            vec![raster("a"), matrix("m"), transform("m"), transform("a")],
            "stage 5, 'transform_with': `connect` names stage 2, 'rasterize', whose raster has \
             the coordinates that the points had before stage 4, 'transform_with' moved them by a \
             matrix"
                .into(),
        ),
        (
            vec![json!({"algoname": "transform_with"})],
            format!(
                "stage 2, 'transform_with': `connect`, the `uid` of an earlier stage that makes \
                 {takes}, is missing"
            ),
        ),
    ] {
        let message = refusal(&after_reader(&stages));
        assert!(message.ends_with(&expected), "{message}\nnot\n{expected}");
    }
}

/// The cells of `region_growing` hold the numbers of trees: a label for points, and nothing
/// to compute with (D387).
#[test]
fn crowns_are_taken_as_labels_alone() {
    let trees = json!({"algoname": "local_maximum", "ws": 3, "connect": "a", "uid": "s"});
    let crowns =
        json!({"algoname": "region_growing", "connect1": "a", "connect2": "s", "uid": "c"});
    let with = |last: Value| after_reader(&[raster("a"), trees.clone(), crowns.clone(), last]);
    let label = json!({"algoname": "transform_with", "connect": "c", "operator": "=",
        "store_in_attribute": "tree", "bilinear": false});
    let read = read(&with(label.clone())).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(read.pipeline.connection(4, ConnectKey::Connect), Some(3));
    let mut smooth = label.clone();
    smooth["bilinear"] = true.into();
    for stage in [
        smooth,
        transform("c"),
        json!({"algoname": "transform_with", "connect": "c", "operator": "+", "bilinear": false}),
        json!({"algoname": "local_maximum", "ws": 3, "connect": "c"}),
        json!({"algoname": "region_growing", "connect1": "c", "connect2": "s"}),
    ] {
        let message = refusal(&with(stage));
        assert!(
            message
                .contains("names stage 4, 'region_growing', whose cells hold the numbers of trees"),
            "{message}"
        );
    }
}

/// A stage made by the library is checked like one of a document.
#[test]
fn a_pipeline_of_the_library_is_checked_too() {
    let from = piped(&[matrix("m")]);
    let with = |stage| {
        let mut stages = from.stages().to_vec();
        stages.push(stage);
        Pipeline::new(from.catalog().clone(), from.options().clone(), stages)
    };
    let transform = |connect| stages::transform_with(connect, Operator::Subtract, None, true);
    let connected = with(transform("m").unwrap()).unwrap();
    assert_eq!(connected.connection(2, ConnectKey::Connect), Some(1));
    assert!(connected.is_taken(1) && !connected.is_taken(2));
    let refused = with(transform("n").unwrap()).unwrap_err().to_string();
    assert!(refused.contains("no stage has this `uid`"), "{refused}");
    // `rasterize` takes a triangulation.
    let wrong = stages::rasterize_triangulation(1.0, "m", "").unwrap();
    let refused = with(wrong).unwrap_err().to_string();
    assert!(
        refused.contains("which makes a matrix, and it takes a triangulation"),
        "{refused}"
    );
    let info = stages::info().unwrap().with_connect("m");
    let refused = with(info).unwrap_err().to_string();
    assert!(refused.contains("it takes no `connect`"), "{refused}");
}

/// A product of a chunk needs the chunk loaded, and the raster the points of the cells
/// at the edge; a matrix does neither (EN-15, EN-16).
#[test]
fn what_a_connection_asks_of_the_plan() {
    let alone = describe(&piped(&[raster("a")]));
    assert_eq!((alone[1].loads, alone[1].buffer), (None, None));
    let of_raster = describe(&piped(&[raster("a"), transform("a")]));
    for description in &of_raster[1..] {
        assert_eq!(description.loads, Some(Loads::Connection));
        let need = description.buffer.unwrap();
        assert_eq!((need.by_area, need.by_query, need.cell), (2.0, 2.0, 2.0));
    }
    assert_eq!(of_raster[2].attributes.writes, ["Z".to_owned()].into());
    // The cells reach beyond the core region, on top of what the triangles need.
    let triangulate = json!({"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z",
        "uid": "t"});
    let of_triangles = |output: &str| {
        let stage = json!({"algoname": "rasterize", "connect": "t", "res": 3, "output": output});
        describe(&piped(&[triangulate.clone(), stage]))
    };
    let run = of_triangles("a.tif");
    assert!(run[1..].iter().all(|d| d.loads == Some(Loads::Connection)));
    assert_eq!(run[1].buffer.unwrap().metres, 20.0);
    let need = run[2].buffer.unwrap();
    assert_eq!((need.by_area, need.cell, need.metres), (3.0, 3.0, 0.0));
    assert!(run[2].memory.per_area > 0.0);
    let per_chunk = of_triangles("a_*.tif");
    assert!(per_chunk[2].memory.per_area > run[2].memory.per_area);
    // Of a raster file the plan knows the cells, and their longer side counts.
    let file = json!({"algoname": "load_raster", "file": "a.tif", "uid": "f"});
    let of_file = describe_with(&piped(&[file, transform("f")]), |_| Some(7.0));
    assert_eq!(of_file[1].loads, Some(Loads::Connection));
    assert!(of_file[1].buffer.is_none());
    assert_eq!(of_file[2].buffer.unwrap().by_area, 7.0);
    let of_matrix = describe(&piped(&[matrix("a"), transform("a")]));
    assert!(of_matrix.iter().all(|d| d.streams() && d.buffer.is_none()));
    assert_eq!(of_matrix[2].attributes.writes.len(), 3);
}

/// ST-14: what `check` says of a matrix, and the numbers of one.
#[test]
fn a_matrix_that_cannot_be_is_refused() {
    let with = |change: &[(usize, Value)]| {
        let mut stage = matrix("m");
        for (place, value) in change {
            stage["matrix"][*place] = value.clone();
        }
        stage
    };
    let mut scales = with(&[(0, 2.into())]);
    let mut short = matrix("m");
    short["matrix"].as_array_mut().unwrap().pop();
    for (stage, expected) in [
        (
            scales.clone(),
            "it scales or shears them, which `check` false allows",
        ),
        (
            with(&[(0, (-1).into())]),
            "mirrors the points, which `check` false allows",
        ),
        (
            with(&[(12, 1.into())]),
            "the last row of the matrix is not 0 0 0 1",
        ),
        (short, "`matrix` must hold 16 numbers, and holds 15"),
    ] {
        let message = refusal(&after_reader(&[stage]));
        assert!(message.starts_with("stage 2, 'load_matrix': "), "{message}");
        assert!(message.ends_with(expected), "{message}");
    }
    scales["check"] = false.into();
    piped(&[scales]);
    let mut set = transform("m");
    set["operator"] = "=".into();
    let message = refusal(&after_reader(&[matrix("m"), set]));
    assert!(
        message.contains("`=` needs `store_in_attribute`"),
        "{message}"
    );
}

/// What a stage that takes a raster has to know before the run.
#[test]
fn the_bands_of_a_raster_have_the_names_of_its_metrics() {
    let raster = json!({"algoname": "rasterize", "res": 1, "method": ["z_max", "count"]});
    let piped = piped(&[raster, matrix("m"), transform("m")]);
    let bands = |index| piped.bands(index);
    assert_eq!(bands(1), ["z_max", "count"]);
    assert!([0, 2, 3].map(bands).iter().all(Vec::is_empty));
}
