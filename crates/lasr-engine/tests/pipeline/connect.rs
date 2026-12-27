//! The connections of a pipeline (EN-1, ST-10): what `connect` may name, found when the
//! document is read, and what a connection asks of the plan.

use lasr_engine::describe::{Description, Files, Loads, Names, Product, describe, describe_with};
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

/// The raster of a file is where it was behind a matrix too, and what a filter makes of it
/// is over the points as they were before (ST-15).
#[test]
fn a_matrix_comes_between_a_filter_of_a_file_and_who_takes_it() {
    let file = json!({"algoname": "load_raster", "file": "a.tif", "uid": "f"});
    let filter =
        |of: &str, uid: &str| json!({"algoname": "focal", "size": 3, "connect": of, "uid": uid});
    let mut moves = transform("m");
    moves["uid"] = "moves".into();
    // The document is read whatever the file is.
    piped(&[file.clone(), matrix("m"), moves.clone(), transform("f")]);
    piped(&[
        file.clone(),
        matrix("m"),
        moves.clone(),
        filter("f", "a"),
        transform("a"),
    ]);
    let refused = refusal(&after_reader(&[
        file,
        filter("f", "a"),
        matrix("m"),
        moves,
        transform("a"),
    ]));
    assert!(
        refused.starts_with(
            "stage 6, 'transform_with': `connect` names stage 3, 'focal', whose raster"
        ),
        "{refused}"
    );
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
    for name in ["region_growing", "random_walker"] {
        labels_alone(name);
    }
}

fn labels_alone(name: &str) {
    let trees = json!({"algoname": "local_maximum", "ws": 3, "connect": "a", "uid": "s"});
    let crowns = json!({"algoname": name, "connect1": "a", "connect2": "s", "uid": "c"});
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
            message.contains(&format!(
                "names stage 4, '{name}', whose cells hold the numbers of trees"
            )),
            "{message}"
        );
        assert!(message.ends_with("alone can take them"), "{message}");
    }
    // D435, V471: the message says what does work.
    let cog = json!({"algoname": "write_cog", "connect": "c", "output": "c.tif"});
    assert_eq!(
        refusal(&with(cog)),
        format!(
            "stage 5, 'write_cog': `connect` names stage 4, '{name}', whose cells hold the \
             numbers of trees, which are known when the run ends: its own `output` writes them \
             as a GeoTIFF, and no COG can be made of them yet"
        )
    );
}

/// ST-31, D374: what only points have is refused where the cells of a raster are looked at.
#[test]
fn tops_of_cells_take_nothing_of_points() {
    let tops = |more: Value| {
        let mut stage = json!({"algoname": "local_maximum", "ws": 3, "connect": "a"});
        let more = more.as_object().unwrap().clone();
        stage.as_object_mut().unwrap().extend(more);
        [raster("a"), stage]
    };
    for (more, named) in [
        (json!({"filter": "Z > 2"}), "`min_height`"),
        (json!({"use_attribute": "Intensity"}), "`use_attribute`"),
        (json!({"record_attributes": true}), "`record_attributes`"),
        (json!({"store_in_attribute": "A"}), "`store_in_attribute`"),
    ] {
        let message = refusal(&after_reader(&tops(more)));
        assert!(
            message.contains("'local_maximum': with `connect`"),
            "{message}"
        );
        assert!(message.contains(named), "{message}");
    }
    // As lasR's writes them, with nothing in them.
    let empty = json!({"filter": [""], "use_attribute": "Z", "record_attributes": false,
        "store_in_attribute": ""});
    assert_eq!(piped(&tops(empty)).stages().len(), 3);
}

/// EN-1, ST-32: each of the two connections of a stage is told by its key.
#[test]
fn each_of_two_connections_is_checked() {
    let trees = |uid: &str| json!({"algoname": "local_maximum", "ws": 3, "uid": uid});
    let grow = |more: Value| {
        let mut stage = json!({"algoname": "region_growing"});
        let more = more.as_object().unwrap().clone();
        stage.as_object_mut().unwrap().extend(more);
        stage
    };
    let both = |first: &str, second: &str| grow(json!({"connect1": first, "connect2": second}));
    let name = "'region_growing': ";
    for (stages, expected) in [
        (
            vec![raster("a"), grow(json!({"connect1": "a"}))],
            "`connect2`, the `uid` of an earlier stage that makes trees, is missing",
        ),
        (
            vec![trees("t"), grow(json!({"connect2": "t"}))],
            "`connect1`, the `uid` of an earlier stage that makes a raster, is missing",
        ),
        (
            vec![raster("a"), trees("t"), both("x", "t")],
            "`connect1` names 'x', and no stage has this `uid`",
        ),
        (
            vec![raster("a"), trees("t"), both("a", "x")],
            "`connect2` names 'x', and no stage has this `uid`",
        ),
        (
            vec![raster("a"), both("a", "t"), trees("t")],
            "`connect2` names stage 4, 'local_maximum', which comes after it",
        ),
        (
            vec![trees("t"), both("a", "t"), raster("a")],
            "`connect1` names stage 4, 'rasterize', which comes after it",
        ),
        (
            vec![raster("a"), trees("t"), both("t", "a")],
            "`connect1` names stage 3, 'local_maximum', which makes trees, and it takes a raster",
        ),
        (
            vec![raster("a"), trees("t"), both("a", "a")],
            "`connect2` names stage 2, 'rasterize', which makes a raster, and it takes trees",
        ),
        (
            vec![
                raster("a"),
                matrix("m"),
                transform("m"),
                trees("t"),
                both("a", "t"),
            ],
            "`connect1` names stage 2, 'rasterize', whose raster has the coordinates that the \
             points had before stage 4, 'transform_with' moved them by a matrix",
        ),
    ] {
        let message = refusal(&after_reader(&stages));
        assert!(
            message.contains(name) && message.ends_with(expected),
            "{message}\nnot\n{expected}"
        );
    }
    // Two connections to one kind of stage each, in either order.
    let connected = piped(&[trees("t"), raster("a"), both("a", "t")]);
    let named = |key| connected.connection(3, key);
    assert_eq!(named(ConnectKey::Connect1), Some(2));
    assert_eq!(named(ConnectKey::Connect2), Some(1));
    assert_eq!(named(ConnectKey::Connect), None);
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

/// The raster of a stage that takes one has its bands, whichever stages are between; one
/// of several is none for `pit_fill` (ST-10).
#[test]
fn a_filter_of_cells_has_the_bands_of_what_it_takes() {
    let two = json!({"algoname": "rasterize", "res": 2, "method": ["max", "count"], "uid": "two"});
    let focal = |from: &str, uid: &str| json!({"algoname": "focal", "connect": from, "uid": uid, "size": 9});
    let fill = |from: &str| json!({"algoname": "pit_fill", "connect": from});
    let surface = json!({"algoname": "spikefree", "uid": "s"});
    let all = [
        two.clone(),
        focal("two", "f"),
        focal("f", "g"),
        surface,
        focal("s", "h"),
        fill("h"),
        raster("one"),
        fill("one"),
    ];
    let pipeline = piped(&all);
    let of = |index| pipeline.bands(index);
    for index in 1..=3 {
        assert_eq!(of(index), ["max", "count"], "{index}");
    }
    for index in 4..=6 {
        assert_eq!(of(index), [""], "{index}");
    }
    assert_eq!((of(8), of(0).len()), (vec!["max".to_owned()], 0));
    let found = describe(&pipeline);
    // Two cells of 2 m to each side; 23 for the defaults of the other, of 1 m.
    let need = |index: usize| found[index].buffer.unwrap();
    assert_eq!((need(2).by_area, need(2).cell), (4.0, 2.0));
    assert_eq!((need(6).by_query, need(6).cell), (23.0, 1.0));
    for index in [2, 3, 5, 6, 8] {
        assert_eq!(found[index].loads, Some(Loads::Connection));
        assert!(!found[index].reads_points && found[index].attributes.reads.is_empty());
        assert!(found[index].memory.working_per_area > 0.0);
    }
    let taken = found[2].memory.product_per_area;
    assert_eq!((taken, found[3].memory.product_per_area), (2.0, 0.0));

    let message = refusal(&after_reader(&[two, focal("two", "f"), fill("f")]));
    let expected = "stage 4, 'pit_fill': `connect` names stage 3, 'focal', whose raster has 2 \
                    bands, and it fills the pits of a raster of one";
    assert!(message.ends_with(expected), "{message}");
    // A chain as long as a document allows asks for no more than its length.
    let mut long = vec![raster("0")];
    long.extend((1..3000).map(|at| focal(&format!("{}", at - 1), &format!("{at}"))));
    assert_eq!(describe(&piped(&long)).len(), 3001);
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
    // Of a raster file the plan knows the cells, and their longer side counts.
    let file = json!({"algoname": "load_raster", "file": "a.tif", "uid": "f"});
    let of_file = describe_with(&piped(&[file, transform("f")]), |_| Some([4.0, 7.0]));
    assert_eq!(of_file[1].loads, Some(Loads::Connection));
    assert!(of_file[1].buffer.is_none());
    assert_eq!(of_file[2].buffer.unwrap().by_area, 7.0);
    // 1.5 bytes for each cell, of 4 by 7 m and of 2 by 2, and 16 for each point, of
    // which those without a value go but with `=`.
    assert_eq!(of_file[2].memory.taken_per_area, 1.5 / 28.0);
    let memory = &of_raster[2].memory;
    assert_eq!((memory.taken_per_area, memory.per_point), (1.5 / 4.0, 16.0));
    for (operator, compacts) in [("-", true), ("+", true), ("=", false)] {
        let mut stage = transform("a");
        stage["operator"] = operator.into();
        stage["store_in_attribute"] = "v".into();
        let description = &describe(&piped(&[raster("a"), stage]))[2];
        assert_eq!(description.memory.compacts, compacts, "{operator}");
        let reads = ["X", "Y", "Z", "v"].map(str::to_owned);
        assert_eq!(description.attributes.reads, Names::These(reads.into()));
    }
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
    let of_matrix = describe(&piped(&[matrix("a"), transform("a")]));
    assert!(of_matrix.iter().all(|d| d.streams() && d.buffer.is_none()));
    assert_eq!(of_matrix[2].attributes.writes.len(), 3);
}

/// IO-60: `write_cog` takes a raster of the run, for which no chunk has to be loaded and
/// which may have been made before a matrix moved the points.
#[test]
fn a_raster_that_is_taken_at_the_end_asks_for_nothing() {
    let cog = |from: &str| json!({"algoname": "write_cog", "connect": from, "output": "c.tif"});
    let piped = piped(&[raster("a"), matrix("m"), transform("m"), cog("a")]);
    assert_eq!(
        (
            piped.connection(4, ConnectKey::Connect),
            piped.taken_at_end(1)
        ),
        (Some(1), Some(4))
    );
    assert!(!piped.is_taken(1) && piped.is_taken(2) && piped.taken_at_end(2).is_none());
    let described = describe(&piped);
    assert!(described.iter().all(|d| d.streams() && d.buffer.is_none()));
    let refused = refusal(&after_reader(&[matrix("m"), cog("m")]));
    assert!(
        refused.contains("which makes a matrix, and it takes a raster"),
        "{refused}"
    );
}

/// A maker whose raster is taken at the end counts as one that writes it as one file,
/// whatever it writes itself (EN-15, EN-24), and the cells of a raster file count too.
#[test]
fn a_raster_that_is_taken_at_the_end_counts_as_a_merged_one() {
    let cog = json!({"algoname": "write_cog", "connect": "a", "output": "c.tif"});
    let maker = |output: &str| {
        json!({"algoname": "rasterize", "res": 2, "window": 6, "method": ["z_mean"],
            "output": output, "uid": "a"})
    };
    let merged = &describe(&piped(&[maker("a.tif")]))[1];
    assert!(merged.memory.patch_per_area > 0.0 && merged.memory.patch_per_point > 0.0);
    for output in ["", "*_a.tif", "a.vrt", "a.tif"] {
        let found = &describe(&piped(&[maker(output), cog.clone()]))[1];
        assert_eq!(found.buffer, merged.buffer, "{output}");
        let patch = |d: &Description| [d.memory.patch_per_area, d.memory.patch_per_point];
        assert_eq!(patch(found), patch(merged), "{output}");
    }
    let file = json!({"algoname": "load_raster", "file": "a.tif", "uid": "a"});
    let of_file = describe_with(&piped(&[file, cog]), |_| Some([2.0, 4.0]));
    assert_eq!(of_file[2].memory.per_area, 0.5);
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

/// `hulls` takes a triangulation or nothing, and reads no points of its own (ST-33).
#[test]
fn what_hulls_takes() {
    let hulls =
        |connect: &str| json!({"algoname": "hulls", "connect": connect, "output": "h.json"});
    let triangles = json!({
        "algoname": "triangulate", "uid": "t", "max_edge": 0, "use_attribute": "Z"
    });
    let alone = &describe(&piped(&[hulls("")]))[1];
    assert!(!alone.reads_points && alone.loads.is_none() && alone.buffer.is_none());
    assert_eq!(alone.product, Product::Vectors(Files::Merged));
    let pipeline = piped(&[triangles.clone(), hulls("t")]);
    assert_eq!(pipeline.connection(2, ConnectKey::Connect), Some(1));
    assert!(pipeline.is_taken(1));
    let of_triangles = &describe(&pipeline)[2];
    assert_eq!(of_triangles.loads, Some(Loads::Connection));
    assert!(of_triangles.buffer.is_none());
    let message = refusal(&after_reader(&[raster("a"), hulls("a")]));
    let expected = "which makes a raster, and it takes a triangulation";
    assert!(message.contains(expected), "{message}");
    // The builder says the same as the document.
    let built = stages::hulls(Some("t"), "h.json").unwrap();
    assert_eq!(built.connect(), Some("t"));
    assert_eq!(built.operation(), pipeline.stages()[2].operation());
    assert_eq!(stages::hulls(None, "").unwrap().connect(), None);
}
