//! `hulls` (ST-33) and `triangulate` with an `output` (ST-34) in runs.

use lasr_engine::engine::{Ended, Engine};
use lasr_engine::result::StageResult;
use serde_json::{Value, json};

use super::made::{Dir, Input, no_files, pool, run, tiles};
use super::{features, is_well};

fn ran(catalog: &Value, stages: &Value, threads: usize) -> Ended {
    let input = Input::new(&tiles(), catalog, stages);
    let plan = input.plan();
    let files = no_files();
    run(Engine::new(&plan).unwrap(), &pool(threads), &files, |_| {})
}

/// A triangulation of the last returns, whose values are the intensity, that writes itself
/// and its hull.
fn both(dir: &Dir, max_edge: f64, attribute: &str) -> Value {
    json!([
        {"algoname": "triangulate", "uid": "t", "max_edge": max_edge,
         "use_attribute": attribute, "output": dir.text("mesh.geojson")},
        {"algoname": "hulls", "connect": "t", "output": dir.text("hulls.geojson")},
    ])
}

/// A corner by its steps, of which none is below a hundred-thousandth.
fn place(position: &Value) -> [i64; 3] {
    let at = |k: usize| position.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    [0, 1, 2].map(|k| (at(k) * 1e5).round() as i64)
}

/// Twice the area of a ring, above 0 when it is counterclockwise.
fn area(ring: &Value) -> i128 {
    let ring: Vec<[i64; 3]> = ring.as_array().unwrap().iter().map(place).collect();
    assert_eq!(ring.first(), ring.last());
    let cross = |pair: &[[i64; 3]]| {
        let [[ax, ay, _], [bx, by, _]] = [pair[0], pair[1]].map(|p| p.map(i128::from));
        ax * by - bx * ay
    };
    ring.windows(2).map(cross).sum()
}

/// The polygons of all features, each with its rings.
fn polygons(features: &[Value]) -> Vec<&Vec<Value>> {
    let of = |feature: &'_ Value| {
        assert_eq!(feature["geometry"]["type"], "MultiPolygon");
        assert_eq!(feature["properties"], json!({}));
    };
    features.iter().for_each(of);
    let all = features
        .iter()
        .flat_map(|f| f["geometry"]["coordinates"].as_array().unwrap());
    all.map(|polygon| polygon.as_array().unwrap()).collect()
}

/// The triangles of a file, sorted, and the area that its polygons cover.
fn read(dir: &Dir) -> (Vec<Vec<[i64; 3]>>, i128, i128) {
    let mesh = features(&dir.read("mesh.geojson"));
    let mut triangles = Vec::new();
    let mut of_mesh = 0;
    for polygon in polygons(&mesh) {
        let [ring] = &polygon[..] else {
            panic!("a triangle with a hole")
        };
        assert!(area(ring) > 0);
        of_mesh += area(ring);
        let ring = ring.as_array().unwrap();
        assert!(ring.len() == 4 && ring[0].as_array().unwrap().len() == 3);
        triangles.push(ring[..3].iter().map(place).collect::<Vec<_>>());
    }
    triangles.sort_unstable();
    let hulls = features(&dir.read("hulls.geojson"));
    let mut of_hulls = 0;
    for polygon in polygons(&hulls) {
        for (k, ring) in polygon.iter().enumerate() {
            assert_eq!(area(ring) > 0, k == 0);
            assert_eq!(ring[0].as_array().unwrap().len(), 2);
            of_hulls += area(ring);
        }
    }
    (triangles, of_mesh, of_hulls)
}

/// With a buffer that shows a chunk all points, the triangles of the chunks are those of a
/// run in one, each once, and so is what the hulls cover, on every number of threads the
/// same bytes. The heights are those of the points, whatever the values are.
#[test]
fn the_chunks_write_what_one_chunk_writes() {
    for (max_edge, attribute) in [(0.0, "Z"), (14.2, "Intensity"), (-14.1, "Z")] {
        let one = Dir::new();
        is_well(&ran(
            &json!({"chunk": 1000}),
            &both(&one, max_edge, attribute),
            2,
        ));
        let expected = read(&one);
        assert!(expected.0.len() > 10, "{}", expected.0.len());
        assert_eq!(expected.1, expected.2);
        for catalog in [json!({"buffer": 300}), json!({"chunk": 40, "buffer": 300})] {
            let mut first = None;
            for threads in [1, 8] {
                let dir = Dir::new();
                let ended = ran(&catalog, &both(&dir, max_edge, attribute), threads);
                is_well(&ended);
                assert_eq!(read(&dir), expected, "{catalog} {max_edge}");
                let bytes = ["mesh.geojson", "hulls.geojson"].map(|name| dir.read(name));
                assert_eq!(*first.get_or_insert_with(|| bytes.clone()), bytes);
                let files = |key: &'static str, name: &str| StageResult::Vectors {
                    key,
                    files: vec![dir.text(name)],
                };
                let results = [
                    files("triangulate", "mesh.geojson"),
                    files("hulls", "hulls.geojson"),
                ];
                assert_eq!(ended.results, results);
                let report = format!("{:?}", ended.report);
                assert!(!report.contains("did not read could change"), "{report}");
            }
        }
    }
}

/// Each chunk writes one feature of its hull (D365), and what is not sure is told once for
/// each stage.
#[test]
fn chunks_with_a_small_buffer_say_what_is_not_sure() {
    let dir = Dir::new();
    let ended = ran(&json!({"chunk": 40}), &both(&dir, 0.0, "Z"), 2);
    is_well(&ended);
    let hulls = features(&dir.read("hulls.geojson"));
    assert!(hulls.len() > 2, "{}", hulls.len());
    let report = format!("{:?}", ended.report);
    let told = report
        .matches("a `buffer` larger than 20 makes them fewer")
        .count();
    assert_eq!(told, 2, "{report}");
}

/// Without a triangle there is no feature, and no crash as in lasR (V391).
#[test]
fn no_triangle_is_no_feature() {
    let dir = Dir::new();
    let mut stages = both(&dir, 0.0, "Z");
    stages[0]["filter"] = "Classification == 77".into();
    is_well(&ran(&json!({}), &stages, 2));
    for name in ["mesh.geojson", "hulls.geojson"] {
        assert_eq!(features(&dir.read(name)), [Value::Null; 0]);
    }
}

/// The box of each file, without a point being read, also in a file for each chunk.
#[test]
fn hulls_of_files_are_their_boxes() {
    let dir = Dir::new();
    let hulls = |name: &str| json!([{"algoname": "hulls", "output": dir.text(name)}]);
    is_well(&ran(&json!({}), &hulls("all.geojson"), 2));
    let all = features(&dir.read("all.geojson"));
    // West and east.
    let box_of = |[w, s, e, n]: [f64; 4]| json!([[[w, s], [e, s], [e, n], [w, n], [w, s]]]);
    let expected = [
        box_of([1000.0, 2000.0, 1100.01, 2100.0]),
        box_of([1099.99, 2000.0, 1200.0, 2100.0]),
    ];
    let found: Vec<_> = all
        .iter()
        .map(|f| f["geometry"]["coordinates"].clone())
        .collect();
    assert_eq!(found, expected);
    assert!(all.iter().all(|f| f["geometry"]["type"] == "Polygon"));
    is_well(&ran(&json!({}), &hulls("*_box.geojson"), 2));
    for (name, feature) in ["west_box.geojson", "east_box.geojson"].iter().zip(&all) {
        assert_eq!(features(&dir.read(name)), std::slice::from_ref(feature));
    }
}

/// Behind a matrix the boxes of what was read lie elsewhere than the points.
#[test]
fn boxes_behind_a_matrix_are_refused() {
    let dir = Dir::new();
    let matrix = [1, 0, 0, 5, 0, 1, 0, 5, 0, 0, 1, 0, 0, 0, 0, 1];
    let moved = |connect: &str| {
        json!([
            {"algoname": "load_matrix", "uid": "m", "matrix": matrix},
            {"algoname": "transform_with", "connect": "m"},
            {"algoname": "triangulate", "uid": "t", "max_edge": 0, "use_attribute": "Z"},
            {"algoname": "hulls", "connect": connect, "output": dir.text("a.geojson")},
        ])
    };
    let input = Input::new(&tiles(), &json!({"chunk": 1000}), &moved(""));
    let plan = input.plan();
    let refused = Engine::new(&plan).err().unwrap().to_string();
    assert!(
        refused.contains("a matrix has moved their points"),
        "{refused}"
    );
    is_well(&ran(&json!({"chunk": 1000}), &moved("t"), 1));
}

/// The sides of all rings, each whichever way it goes.
fn sides(polygons: &[&Vec<Value>]) -> Vec<[[i64; 3]; 2]> {
    let mut sides = Vec::new();
    for ring in polygons.iter().copied().flatten() {
        let ring: Vec<_> = ring.as_array().unwrap().iter().map(place).collect();
        sides.extend(ring.windows(2).map(|w| [w[0].min(w[1]), w[0].max(w[1])]));
    }
    sides
}

/// What the deviations of `hulls_parts`, `hulls_chunks` and `mesh_chunks` leave open. Of
/// parts and holes the sides are those of lasR, which puts them into one polygon (V392). In
/// chunks the hulls cover what one chunk covers, and the triangles are those of one, each
/// once, when the buffer shows them all; else some that are not sure are others (V391, V393).
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_the_triangles_are_those_of_lasr() {
    let points = std::env::var("LASR_RS_DATA").expect("LASR_RS_DATA is not set");
    let points = [format!("{points}/lasr/Topography.las")];
    let write = |catalog: &Value, max_edge: f64| {
        let dir = Dir::new();
        let mut stages = both(&dir, max_edge, "Z");
        stages[0]["filter"] = "Classification == 2".into();
        let input = Input::new(&points, catalog, &stages);
        let plan = input.plan();
        let files = no_files();
        is_well(&run(Engine::new(&plan).unwrap(), &pool(4), &files, |_| {}));
        dir
    };
    let golden = |name: &str| {
        let path = super::golden::path(&format!("tests/golden/{name}.geojson.json"));
        features(&std::fs::read_to_string(path).unwrap())
    };
    let set = |mut sides: Vec<_>| {
        sides.sort_unstable();
        sides.dedup();
        sides
    };

    let parts = features(&write(&json!({}), 4.0).read("hulls.geojson"));
    let found = sides(&polygons(&parts));
    assert_eq!(set(found.clone()).len(), found.len());
    let of_lasr = golden("hulls_parts/hulls");
    let rings = of_lasr[0]["geometry"]["coordinates"].as_array().unwrap();
    let rings: Vec<&Vec<Value>> = match of_lasr[0]["geometry"]["type"].as_str().unwrap() {
        "Polygon" => vec![rings],
        _ => rings.iter().map(|p| p.as_array().unwrap()).collect(),
    };
    assert!(found.len() > 6000, "{}", found.len());
    assert!(set(found) == set(sides(&rings)));

    let squares = json!({"chunk": 100});
    let covered = |dir: &Dir| read(dir).2;
    assert_eq!(
        covered(&write(&squares, 15.0)),
        covered(&write(&json!({}), 15.0))
    );

    let triangles = |catalog: &Value| read(&write(catalog, -12.0)).0;
    let one = triangles(&json!({}));
    assert_eq!(triangles(&json!({"chunk": 100, "buffer": 500})), one);
    // 33 are counted as not sure.
    let chunks = triangles(&squares);
    assert!(chunks.windows(2).all(|pair| pair[0] != pair[1]));
    let others = chunks.iter().filter(|t| one.binary_search(t).is_err());
    let others = others.count();
    assert!(others <= 33, "{others} of {}", chunks.len());
}
