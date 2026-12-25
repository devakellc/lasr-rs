//! What a run says when a triangulation without a triangle, or a raster without a value,
//! leaves the stages that take it with nothing (D455).

use serde_json::{Value, json};

use super::gaps::{tile, written};
use super::made::{Dir, text};
use super::random::Rng;
use super::runs::{Made, WAYS, Way, made, made_failing};

const NOBODY: &str = "Classification == 99";

fn triangles(filter: &str) -> Value {
    json!({"algoname": "triangulate", "uid": "g", "max_edge": 0, "use_attribute": "Z",
        "filter": filter})
}

fn highest(filter: &str) -> Value {
    json!({"algoname": "rasterize", "uid": "r", "res": 2, "method": "max", "filter": filter})
}

fn heights(dir: &Dir) -> Value {
    json!({"algoname": "rasterize", "uid": "r", "connect": "g", "res": 2,
        "output": dir.text("r.tif")})
}

fn with(from: &str, operator: &str) -> Value {
    let mut stage = json!({"algoname": "transform_with", "connect": from, "operator": operator});
    if operator == "=" {
        stage["store_in_attribute"] = json!("Z");
    }
    stage
}

/// Two tiles side by side, of which the first goes from 0 to 20 along X.
fn files(dir: &Dir) -> Vec<String> {
    let mut r = Rng(3);
    let tiles = [[0.0, 0.0, 20.0, 20.0], [20.0, 0.0, 40.0, 20.0]];
    let tiles = tiles.map(|at| tile(&mut r, at, 200));
    written(dir, &tiles)
}

fn ran(files: &[String], stages: &dyn Fn(&Dir) -> Value, way: Way) -> Made {
    let dir = Dir::new();
    let text = text(files, &json!({"chunk": 0}), &stages(&dir));
    made(&String::from_utf8(text).unwrap(), &dir, way, &|| false)
}

/// The warnings of nothing, in every way to run; they are the same.
fn told(stages: &dyn Fn(&Dir) -> Value) -> Vec<String> {
    let dir = Dir::new();
    let files = files(&dir);
    let all = WAYS.map(|way| {
        let mut warnings = ran(&files, stages, way).well().warnings;
        warnings.retain(|w| w.contains("in the whole run"));
        warnings
    });
    assert!(all.iter().all(|one| *one == all[0]), "{all:?}");
    all[0].clone()
}

const LOOK: &str = "no point meets its `filter`, 'Classification == 99'; `npoints_per_class` of \
                    `summarise` says which classes the points have";

/// One warning for the run, by the stage that made nothing, which names those that take it.
#[test]
fn stages_that_get_nothing_are_told_of() {
    let trees = |dir: &Dir| {
        json!({"algoname": "local_maximum", "uid": "t", "connect": "r", "ws": 5, "min_height": 0,
            "output": dir.text("t.geojson")})
    };
    let focal = |dir: &Dir| {
        json!({"algoname": "focal", "uid": "f", "connect": "r", "size": 6, "fun": "mean",
            "output": dir.text("f.tif")})
    };
    type Stages<'a> = &'a dyn Fn(&Dir) -> Value;
    let of_triangles: [(Stages<'_>, &str); 4] = [
        (
            &|dir| json!([triangles(NOBODY), heights(dir)]),
            "stage 4, 'rasterize', gets nothing",
        ),
        (
            &|dir| {
                json!([triangles(NOBODY),
                {"algoname": "hulls", "connect": "g", "output": dir.text("h.geojson")}])
            },
            "stage 4, 'hulls', gets nothing",
        ),
        (
            &|_| json!([triangles(NOBODY), with("g", "=")]),
            "stage 4, 'transform_with', gets nothing",
        ),
        // The raster of nothing says no more, and neither does what takes that.
        (
            &|dir| {
                json!([
                    triangles(NOBODY),
                    heights(dir),
                    with("g", "="),
                    focal(dir),
                    trees(dir)
                ])
            },
            "stage 4, 'rasterize', and stage 5, 'transform_with', get nothing",
        ),
    ];
    for (stages, takers) in of_triangles {
        let expected = format!(
            "stage 3, 'triangulate': there is no triangle in the whole run, and {takers}: {LOOK}"
        );
        assert_eq!(told(stages), [expected]);
    }
    let of_raster: [(Stages<'_>, &str); 6] = [
        (&|dir| json!([highest(NOBODY), focal(dir)]), "'focal'"),
        (
            &|dir| {
                json!([highest(NOBODY), {"algoname": "pit_fill", "connect": "r",
                "output": dir.text("p.tif")}])
            },
            "'pit_fill'",
        ),
        (
            &|dir| json!([highest(NOBODY), trees(dir)]),
            "'local_maximum'",
        ),
        (
            &|dir| {
                json!([highest(NOBODY), {"algoname": "write_cog", "connect": "r",
                "output": dir.text("c.tif")}])
            },
            "'write_cog'",
        ),
        (
            &|_| json!([highest(NOBODY), with("r", "=")]),
            "'transform_with'",
        ),
        (
            &|dir| {
                json!([highest(NOBODY), trees(dir), {"algoname": "region_growing",
                "connect1": "r", "connect2": "t", "th_tree": 2, "th_seed": 0.45, "th_cr": 0.55,
                "max_cr": 20, "output": dir.text("g.tif")}])
            },
            "'local_maximum', and stage 5, 'region_growing'",
        ),
    ];
    for (stages, takers) in of_raster {
        let gets = if takers.contains("and") {
            "get"
        } else {
            "gets"
        };
        let expected = format!(
            "stage 3, 'rasterize': there is no cell with a value in the whole run, and stage 4, \
             {takers}, {gets} nothing: {LOOK}"
        );
        assert_eq!(told(stages), [expected]);
    }
}

/// Points that make no triangle, a filter without classes, and none.
#[test]
fn the_reason_is_told() {
    let of = |before: Vec<Value>, filter: &'static str| {
        let case = json!([before, filter]);
        let said = told(&move |dir| {
            let mut stages = before.clone();
            stages.extend([triangles(filter), heights(dir)]);
            json!(stages)
        });
        let [said] = &said[..] else {
            panic!("{case}: {said:?}")
        };
        said.split_once(" nothing: ").unwrap().1.to_owned()
    };
    assert_eq!(
        of(vec![], "Z > 1000"),
        "no point meets its `filter`, 'Z > 1000'"
    );
    assert_eq!(
        of(vec![], "X <= 0"),
        "no chunk has three points that are not on one line and meet its `filter`, 'X <= 0'"
    );
    // This stage deletes the points that meet its filter.
    let nobody = json!({"algoname": "filter", "filter": "Classification != 99"});
    assert_eq!(of(vec![nobody], ""), "no point came to it");
    let line = json!({"algoname": "filter", "filter": "X > 0"});
    assert_eq!(
        of(vec![line], ""),
        "no chunk has three points that are not on one line"
    );
}

/// Where no point is in the whole run, no warning advises a buffer; where a query may have
/// left some out, one can.
#[test]
fn no_buffer_is_advised_where_there_is_no_point() {
    let focal = |dir: &Dir| {
        json!({"algoname": "focal", "uid": "f", "connect": "r", "size": 6, "fun": "mean",
            "output": dir.text("f.tif")})
    };
    let dir = Dir::new();
    // Wider than what a chunk reads around it.
    let mut r = Rng(5);
    let tiles = [[0.0, 0.0, 60.0, 60.0], [60.0, 0.0, 120.0, 60.0]];
    let files = written(&dir, &tiles.map(|at| tile(&mut r, at, 100)));
    let advised = |stages: &dyn Fn(&Dir) -> Value, reader: Value| {
        let dir = Dir::new();
        let mut all = vec![json!({"algoname": "build_catalog", "files": files}), reader];
        all.extend(stages(&dir).as_array().unwrap().iter().cloned());
        let text = json!({"pipeline": all}).to_string();
        let warnings = made(&text, &dir, WAYS[1], &|| false).well().warnings;
        assert!(!warnings.is_empty());
        warnings.iter().any(|w| w.contains("`buffer`"))
    };
    let all = || json!({"algoname": "reader"});
    let query = || json!({"algoname": "reader", "xcenter": [10], "ycenter": [10], "radius": [5]});
    let nobody = |dir: &Dir| json!([triangles(NOBODY), heights(dir)]);
    assert!(!advised(&nobody, all()));
    assert!(advised(&nobody, query()));
    let filtered = |dir: &Dir| json!([triangles(NOBODY), heights(dir), focal(dir)]);
    assert!(!advised(&filtered, all()));
    for operator in ["=", "-"] {
        let of = |_: &Dir| json!([triangles(NOBODY), with("g", operator)]);
        assert!(!advised(&of, all()));
        let of = |dir: &Dir| json!([triangles(NOBODY), heights(dir), with("r", operator)]);
        assert!(!advised(&of, all()));
    }
    // What a source without chunks, a stopped chunk and a failed one had is not known.
    let some = |catalog: Value, before: Option<Value>, fails: Option<usize>| {
        let dir = Dir::new();
        let mut first = json!({"algoname": "build_catalog", "files": files});
        let catalog = catalog.as_object().unwrap().clone();
        first.as_object_mut().unwrap().extend(catalog);
        let mut stages = vec![first, all()];
        stages.extend(before);
        stages.extend([triangles(NOBODY), heights(&dir)]);
        let text = json!({"pipeline": stages}).to_string();
        let made = made_failing(&text, &dir, WAYS[2], &|| false, fails);
        assert_eq!(made.ended.failed.len(), usize::from(fails == Some(1)));
        let mut warnings = made.warnings.iter();
        warnings.any(|w| w.contains("could change cells of the raster"))
    };
    let kept = || Some(json!({"algoname": "filter", "filter": "Z < 0"}));
    let stop = json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": 2});
    assert!(!some(json!({}), None, None));
    assert!(some(json!({"noprocess": [false, true]}), None, None));
    assert!(some(json!({}), Some(stop), None));
    assert!(!some(json!({}), kept(), Some(9)));
    assert!(some(json!({}), kept(), Some(1)));
    // Two points in one chunk: others could make triangles with them.
    let few = |dir: &Dir| json!([triangles("X < 0.05"), heights(dir)]);
    assert!(advised(&few, all()));
    // No triangle counts, and each chunk read more than the edge of one that would. With a
    // larger edge than the buffer one can be missing.
    let edges = |max_edge: f64, buffer: f64, taker: fn(&Dir) -> Vec<Value>| {
        let dir = Dir::new();
        let mut small = triangles("");
        small["max_edge"] = json!(max_edge);
        let mut stages = vec![
            json!({"algoname": "build_catalog", "files": files, "buffer": buffer}),
            all(),
            small,
        ];
        stages.extend(taker(&dir));
        let text = json!({"pipeline": stages}).to_string();
        let warnings = made(&text, &dir, WAYS[1], &|| false).well().warnings;
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("leaves out every triangle"))
        );
        warnings.iter().any(|w| w.contains("`buffer`"))
    };
    let takers: [fn(&Dir) -> Vec<Value>; 3] = [
        |dir| vec![heights(dir)],
        |_| vec![with("g", "=")],
        |dir| vec![heights(dir), with("r", "-")],
    ];
    for taker in takers {
        assert!(!edges(0.01, 0.0, taker));
        assert!(edges(-1000.0, 0.0, taker));
    }
}

/// The filter of the reader leaves out points of every stage, and is named with the class
/// that it asks for, also as a flag.
#[test]
fn the_filter_of_the_reader_is_told() {
    let of = |of_reader: &str, own: &str| {
        let dir = Dir::new();
        let files = files(&dir);
        let all = json!({"pipeline": [{"algoname": "build_catalog", "files": files},
            {"algoname": "reader", "filter": of_reader}, triangles(own), heights(&dir)]});
        let mut warnings = made(&all.to_string(), &dir, WAYS[1], &|| false)
            .well()
            .warnings;
        warnings.retain(|w| w.contains("in the whole run"));
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        warnings[0].split_once(" nothing: ").unwrap().1.to_owned()
    };
    let look = "; `npoints_per_class` of `summarise` says which classes the points have";
    for text in [NOBODY, "-keep_class 9"] {
        let reader = format!(", and the `filter` of stage 2, 'reader', is '{text}'");
        assert_eq!(of(text, ""), format!("no point came to it{reader}{look}"));
        let own = "no point meets its `filter`, 'Z < 5'";
        assert_eq!(of(text, "Z < 5"), format!("{own}{reader}{look}"));
    }
}

/// Triangles that `max_edge` leaves out, all of them, and a surface of one point: there are
/// points, and nothing is made of them.
#[test]
fn points_of_which_nothing_is_made_are_told_of() {
    let small = |max_edge: f64| {
        let mut stage = triangles("");
        stage["max_edge"] = json!(max_edge);
        stage
    };
    let start = "stage 3, 'triangulate': there is no triangle in the whole run, and stage 4, ";
    let stages = |dir: &Dir| json!([small(0.01), heights(dir)]);
    let end = "'rasterize', gets nothing: its `max_edge` of 0.01 leaves out every triangle";
    assert_eq!(told(&stages), [format!("{start}{end}")]);
    let stages = |_: &Dir| json!([small(0.01), with("g", "=")]);
    let end = "'transform_with', gets nothing: its `max_edge` of 0.01 leaves out every triangle";
    assert_eq!(told(&stages), [format!("{start}{end}")]);
    assert_eq!(told(&|dir| json!([small(5.0), heights(dir)])), [""; 0]);

    let surface = |filter: &'static str| {
        told(&move |dir| {
            json!([{"algoname": "spikefree", "uid": "r", "res": 2, "freeze_distance": 2,
                "filter": filter},
            {"algoname": "focal", "connect": "r", "size": 6, "fun": "mean",
                "output": dir.text("f.tif")}])
        })
    };
    let start = "stage 3, 'spikefree': there is no cell with a value in the whole run, and \
                 stage 4, 'focal', gets nothing: ";
    let end = "its points make no triangle over the centre of a cell";
    assert_eq!(surface("X <= 0"), [format!("{start}{end}")]);
    assert_eq!(surface(NOBODY), [format!("{start}{LOOK}")]);
    assert_eq!(surface(""), [""; 0]);
}

/// None when one chunk had something, when nobody takes it, when the taker speaks itself
/// or got the value of a point, and when a chunk failed.
#[test]
fn a_run_that_gave_something_says_nothing() {
    let west = "X < 15";
    for stages in [
        &|dir: &Dir| json!([triangles(west), heights(dir)]) as Value,
        &|dir: &Dir| {
            json!([highest(west), {"algoname": "focal", "connect": "r", "size": 6,
            "fun": "mean", "output": dir.text("f.tif")}])
        },
        &|_: &Dir| json!([triangles(NOBODY)]),
        &|_: &Dir| json!([triangles(NOBODY), with("g", "-")]),
        &|_: &Dir| json!([highest(NOBODY), with("r", "+")]),
        &|_: &Dir| json!([triangles("X <= 0"), with("g", "=")]),
    ] as [&dyn Fn(&Dir) -> Value; 6]
    {
        assert_eq!(told(stages), [""; 0]);
    }
    // A stage in the place of `filter` fails one of the two chunks, or none.
    let input = Dir::new();
    let files = files(&input);
    for (fails, count) in [(Some(1), 0), (Some(9), 1)] {
        let dir = Dir::new();
        let stages = json!([{"algoname": "filter", "filter": "Z < 0"}, triangles(NOBODY),
            heights(&dir)]);
        let text = String::from_utf8(text(&files, &json!({"chunk": 0}), &stages)).unwrap();
        let made = made_failing(&text, &dir, WAYS[2], &|| false, fails);
        assert_eq!(made.ended.failed.len(), 1 - count);
        let told = made.warnings.iter();
        let told = told.filter(|w| w.contains("in the whole run")).count();
        assert_eq!(told, count, "{:?}", made.warnings);
    }
}
