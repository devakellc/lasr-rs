//! `hulls` (ST-33) and `triangulate` with an `output` (ST-34) in runs.

use std::sync::Mutex;

use lasrust_engine::engine::{Ended, Engine, Needs, Outlook, RunKind};
use lasrust_engine::reads::ReadPlan;
use lasrust_engine::result::StageResult;
use serde_json::{Value, json};

use super::made::{Dir, Input, hooked, no_files, pool, run, tiles};
use super::random::Random;
use super::{features, is_well};

fn ran(catalog: &Value, stages: &Value, threads: usize) -> Ended {
    ran_over(&tiles(), catalog, stages, threads)
}

fn ran_over(files: &[String], catalog: &Value, stages: &Value, threads: usize) -> Ended {
    let input = Input::new(files, catalog, stages);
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
    let of = |name: &str| features(&dir.read(name));
    read_of(&of("mesh.geojson"), &of("hulls.geojson"))
}

/// The same of these features.
fn read_of(mesh: &[Value], hulls: &[Value]) -> (Vec<Vec<[i64; 3]>>, i128, i128) {
    let mut triangles = Vec::new();
    let mut of_mesh = 0;
    for polygon in polygons(mesh) {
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
    let mut of_hulls = 0;
    for polygon in polygons(hulls) {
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

/// Writes a LAS 1.2 file of points in centimetres, whose box is theirs.
fn write_las(dir: &Dir, name: &str, points: &[[i32; 3]]) -> String {
    let mut file = vec![0; 227];
    let mut put = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
    let count = points.len() as u32;
    put(0, b"LASF");
    put(24, &[1, 2]);
    put(94, &227u16.to_le_bytes());
    put(96, &227u32.to_le_bytes());
    put(105, &20u16.to_le_bytes());
    put(107, &count.to_le_bytes());
    put(111, &count.to_le_bytes());
    for axis in 0..3 {
        put(131 + 8 * axis, &0.01f64.to_le_bytes());
        let all = || points.iter().map(|p| p[axis]);
        let ends = [all().max().unwrap(), all().min().unwrap()];
        for (k, end) in ends.into_iter().enumerate() {
            put(
                179 + 16 * axis + 8 * k,
                &(f64::from(end) * 0.01).to_le_bytes(),
            );
        }
    }
    for point in points {
        point.iter().for_each(|v| file.extend(v.to_le_bytes()));
        // The first of one return, of class 1.
        file.extend([0, 0, 0b1001, 1, 0, 0, 0, 0]);
    }
    std::fs::write(dir.0.join(name), file).unwrap();
    dir.text(name)
}

/// D407: strips of 60 m that overlap, 20 m apart, of which one makes no chunk, and which
/// share points or not, give each triangle of one chunk that has a corner of a file with a
/// chunk, once. The boxes of three meet in the middle, and a point there does not say by
/// its place which file has it. A `sort` before mixes the points of the files, and a filter
/// takes some out.
#[test]
fn strips_that_overlap_write_each_triangle_once() {
    let mut r = Random::new(407);
    for round in 0..8 {
        let dir = Dir::new();
        let left_out = [Some(2), Some(1), None, Some(0)][round % 4];
        let mut of_files: [Vec<[i32; 3]>; 3] = Default::default();
        // The points of files with a chunk, by their places.
        let mut owned = std::collections::HashSet::new();
        for number in 0..3000 {
            let file = number % 3;
            let west = 2000 * file as i32;
            let mut below = |most: u32| r.below(most) as i32;
            let point = [west + below(6001), below(10_001), below(3000)];
            let is_shared = round >= 4 && below(3) == 0;
            let has = |of: usize| {
                let west = 2000 * of as i32;
                of == file || (is_shared && (west..=west + 6000).contains(&point[0]))
            };
            for (of, points) in of_files.iter_mut().enumerate().filter(|&(of, _)| has(of)) {
                points.push(point);
                if Some(of) != left_out && point[2] >= 300 {
                    owned.insert([point[0], point[1]].map(|v| i64::from(v) * 1000));
                }
            }
        }
        let files: Vec<String> = (of_files.iter().enumerate())
            .map(|(k, points)| write_las(&dir, &format!("{k}.las"), points))
            .collect();
        let max_edge = [0.0, 6.0][round / 2 % 2];
        let mut stages = vec![
            json!({"algoname": "filter", "filter": "Z < 3"}),
            json!({"algoname": "sort"}),
        ];
        // The heights are those of the points, whatever the values are: here all 0.
        let attribute = ["Z", "Intensity"][round % 2];
        let own = both(&dir, max_edge, attribute);
        stages.extend(own.as_array().unwrap().iter().cloned());
        let stages = Value::from(stages);
        is_well(&ran_over(&files, &json!({"chunk": 1000}), &stages, 2));
        let is_owned = |corner: &[i64; 3]| owned.contains(&[corner[0], corner[1]]);
        let mut expected = read(&dir).0;
        let all = expected.len();
        expected.retain(|triangle| triangle.iter().any(is_owned));
        assert!(expected.len() > 1000, "{}", expected.len());
        assert!(left_out.is_none() || max_edge > 0.0 || expected.len() < all);
        let noprocess: Vec<bool> = (0..3).map(|file| Some(file) == left_out).collect();
        let catalog = json!({"buffer": 200, "noprocess": noprocess});
        let ended = ran_over(&files, &catalog, &stages, 4);
        is_well(&ended);
        let (triangles, of_mesh, of_hulls) = read(&dir);
        assert!(triangles == expected, "{round}: {}", triangles.len());
        assert_eq!(of_mesh, of_hulls);
        let points: std::collections::HashSet<_> = of_files.iter().flatten().collect();
        let mut corners = triangles.iter().flatten();
        assert!(corners.all(|c| points.contains(&c.map(|v| (v / 1000) as i32))));
        let report = format!("{:?}", ended.report);
        assert!(!report.contains("wider than the gaps"), "{report}");
    }
}

/// D388 behind a matrix, where the place of a point no longer says which query holds it:
/// two queries side by side, whose edge triangles cross, write each triangle that has a
/// corner in one of them once.
#[test]
fn queries_behind_a_matrix_write_each_triangle_once() {
    let mut r = Random::new(388);
    let dir = Dir::new();
    let points: Vec<_> = (0..3000)
        .map(|_| [r.below(10_001), r.below(10_001), r.below(500)].map(|v| v as i32))
        .collect();
    let file = write_las(&dir, "all.las", &points);
    // A quarter turn, which keeps the steps, and a way of a kilometre.
    let matrix = [0, -1, 0, 1000, 1, 0, 0, 50, 0, 0, 1, 0, 0, 0, 0, 1];
    let mut stages = vec![
        json!({"algoname": "load_matrix", "uid": "m", "matrix": matrix}),
        json!({"algoname": "transform_with", "connect": "m"}),
    ];
    stages.extend(both(&dir, 0.0, "Z").as_array().unwrap().iter().cloned());
    let files = std::slice::from_ref(&file);
    let whole = json!({"chunk": 1000});
    is_well(&ran_over(files, &whole, &Value::from(stages.clone()), 2));
    let held = |[x, y, _]: &[i32; 3]| (2000..=8000).contains(x) && (3000..=7000).contains(y);
    let held = points.iter().filter(|point| held(point));
    let turned = held.map(|[x, y, _]| [100_000 - y, 5000 + x].map(|v| i64::from(v) * 1000));
    let held: std::collections::HashSet<_> = turned.collect();
    let mut expected = read(&dir).0;
    let all = expected.len();
    expected.retain(|corners| corners.iter().any(|c| held.contains(&[c[0], c[1]])));
    assert!(expected.len() > 500 && expected.len() < all - 500);
    let queries = json!({"algoname": "reader",
        "xmin": [20, 50.005], "ymin": [30, 30], "xmax": [50, 80], "ymax": [70, 70]});
    let mut document = vec![
        json!({"algoname": "build_catalog", "files": files, "buffer": 200}),
        queries,
    ];
    document.extend(stages);
    let input = Input::of(json!({ "pipeline": document }).to_string().as_bytes());
    let plan = input.plan();
    let files = no_files();
    is_well(&run(Engine::new(&plan).unwrap(), &pool(2), &files, |_| {}));
    let (triangles, of_mesh, of_hulls) = read(&dir);
    assert!(
        triangles == expected,
        "{} of {}",
        triangles.len(),
        expected.len()
    );
    assert_eq!(of_mesh, of_hulls);
}

/// D420: queries that overlap write each triangle once into the file of the run, that of the
/// first query that owns its first corner, whatever the number of threads. D423: a file for
/// each query has the triangles that the query has alone, those with a corner in it.
/// Circles are among them.
#[test]
fn queries_that_overlap_write_each_triangle_once() {
    let mut r = Random::new(420);
    let dir = Dir::new();
    let points: Vec<_> = (0..3000)
        .map(|_| [r.below(10_001), r.below(10_001), r.below(500)].map(|v| v as i32))
        .collect();
    let file = [write_las(&dir, "all.las", &points)];
    is_well(&ran_over(&file, &json!({}), &both(&dir, 0.0, "Z"), 2));
    let all = read(&dir).0;
    let boxes = |b: &[[f64; 4]]| {
        let of = |k: usize| b.iter().map(|b| b[k]).collect::<Vec<_>>();
        json!({"algoname": "reader",
            "xmin": of(0), "ymin": of(1), "xmax": of(2), "ymax": of(3)})
    };
    let discs = |c: &[[f64; 3]]| {
        let of = |k: usize| c.iter().map(|c| c[k]).collect::<Vec<_>>();
        json!({"algoname": "reader", "xcenter": of(0), "ycenter": of(1), "radius": of(2)})
    };
    type Holds = Box<dyn Fn([f64; 2]) -> bool>;
    let rectangle = |b: [f64; 4]| -> Holds {
        Box::new(move |[x, y]| b[0] <= x && x <= b[2] && b[1] <= y && y <= b[3])
    };
    let disc = |[cx, cy, radius]: [f64; 3]| -> Holds {
        Box::new(move |[x, y]| (x - cx).powi(2) + (y - cy).powi(2) <= radius * radius)
    };
    let two = [
        [20.005, 20.005, 60.005, 70.005],
        [40.005, 30.005, 80.005, 80.005],
    ];
    // The last holds the middle of both others.
    let three = [two[1], two[0], [30.005, 10.005, 70.005, 60.005]];
    let round = [
        [35.0, 40.0, 20.005],
        [55.0, 45.0, 22.005],
        [45.0, 60.0, 18.005],
    ];
    for (reader, queries) in [
        (boxes(&two), two.map(rectangle).into_iter().collect()),
        (boxes(&three), three.map(rectangle).into_iter().collect()),
        (
            discs(&round),
            round.map(disc).into_iter().collect::<Vec<Holds>>(),
        ),
    ] {
        let holds = |query: usize, corner: &[i64; 3]| {
            queries[query]([0, 1].map(|k| corner[k] as f64 * 1e-5))
        };
        // The queries that own the first corner that any owns.
        let owners = |triangle: &Vec<[i64; 3]>| -> Vec<usize> {
            let mut corners = triangle.clone();
            corners.sort_unstable();
            let of = |corner| (0..queries.len()).filter(move |&query| holds(query, corner));
            let mut owners = corners.iter().map(|corner| of(corner).collect::<Vec<_>>());
            owners.find(|owners| !owners.is_empty()).unwrap_or_default()
        };
        let runs = |stages: &Value, threads: usize| {
            let mut document = vec![
                json!({"algoname": "build_catalog", "files": file, "buffer": 200}),
                reader.clone(),
            ];
            document.extend(stages.as_array().unwrap().iter().cloned());
            let input = Input::of(json!({ "pipeline": document }).to_string().as_bytes());
            let plan = input.plan();
            assert_eq!(plan.chunks().len(), queries.len());
            let files = no_files();
            let engine = Engine::new(&plan).unwrap();
            is_well(&run(engine, &pool(threads), &files, |_| {}));
        };
        let expected: Vec<_> = all.iter().filter(|t| !owners(t).is_empty()).collect();
        let several = expected.iter().filter(|t| owners(t).len() > 1).count();
        assert!(
            several > 200 && expected.len() < all.len() - 500,
            "{several}"
        );
        for threads in [1, 4] {
            runs(&both(&dir, 0.0, "Z"), threads);
            let (found, of_mesh, of_hulls) = read(&dir);
            assert!(found.iter().eq(expected.iter().copied()), "{}", found.len());
            assert_eq!(of_mesh, of_hulls);
        }
        // A file for each query.
        let own = Dir::new();
        let mut stages = both(&own, 0.0, "Z");
        stages[0]["output"] = own.text("mesh*.geojson").into();
        stages[1]["output"] = own.text("hulls*.geojson").into();
        runs(&stages, 4);
        let names = own.names();
        let of = |what: &str| -> Vec<&String> {
            names.iter().filter(|name| name.starts_with(what)).collect()
        };
        let (meshes, hulls) = (of("mesh"), of("hulls"));
        assert_eq!((meshes.len(), hulls.len()), (queries.len(), queries.len()));
        let mut found = std::collections::BTreeSet::new();
        for (mesh, hull) in meshes.into_iter().zip(hulls) {
            for (from, to) in [(mesh, "mesh.geojson"), (hull, "hulls.geojson")] {
                std::fs::rename(own.0.join(from), own.0.join(to)).unwrap();
            }
            let (triangles, of_mesh, of_hulls) = read(&own);
            assert_eq!(of_mesh, of_hulls);
            let of = |&query: &usize| {
                let has = |t: &&Vec<[i64; 3]>| t.iter().any(|corner| holds(query, corner));
                all.iter().filter(has).eq(triangles.iter())
            };
            let query = (0..queries.len()).find(of);
            assert!(query.is_some_and(|query| found.insert(query)), "{mesh}");
        }
    }
}

/// D424: a query that is stopped before the triangles are written owns none of them: those
/// that it shares are of the first query that is not stopped, and none is lost.
#[test]
fn a_stopped_query_leaves_its_triangles_to_the_others() {
    let mut r = Random::new(424);
    let dir = Dir::new();
    let points: Vec<_> = (0..1500)
        .map(|_| [r.below(10_001), r.below(10_001), r.below(500)].map(|v| v as i32))
        .collect();
    let file = [write_las(&dir, "all.las", &points)];
    is_well(&ran_over(&file, &json!({}), &both(&dir, 0.0, "Z"), 2));
    let all = read(&dir).0;
    let queries = [
        [20.005, 20.005, 60.005, 70.005],
        [40.005, 30.005, 80.005, 80.005],
        [30.005, 10.005, 70.005, 60.005],
    ];
    let of = |k: usize| queries.map(|b| b[k]);
    let reader = json!({"algoname": "reader",
        "xmin": of(0), "ymin": of(1), "xmax": of(2), "ymax": of(3)});
    let holds = |query: usize, corner: &[i64; 3]| {
        let [x, y] = [0, 1].map(|k| corner[k] as f64 * 1e-5);
        let [west, south, east, north] = queries[query];
        west <= x && x <= east && south <= y && y <= north
    };
    // The first query is stopped, the first two, and none.
    for stopped in [1, 2, 0] {
        let has = |t: &&Vec<[i64; 3]>| {
            t.iter()
                .any(|corner| (stopped..3).any(|query| holds(query, corner)))
        };
        let expected: Vec<_> = all.iter().filter(has).collect();
        let shared = expected
            .iter()
            .filter(|t| t.iter().any(|corner| holds(0, corner)));
        assert!(shared.count() > 100);
        let mut document = vec![
            json!({"algoname": "build_catalog", "files": file, "buffer": 200}),
            reader.clone(),
            json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": stopped + 1}),
        ];
        document.extend(both(&dir, 0.0, "Z").as_array().unwrap().iter().cloned());
        let input = Input::of(json!({ "pipeline": document }).to_string().as_bytes());
        let plan = input.plan();
        for threads in [1, 4] {
            let files = no_files();
            let engine = Engine::new(&plan).unwrap();
            is_well(&run(engine, &pool(threads), &files, |_| {}));
            let (found, of_mesh, of_hulls) = read(&dir);
            assert!(
                found.iter().eq(expected.iter().copied()),
                "{stopped}: {} of {}",
                found.len(),
                expected.len()
            );
            assert_eq!(of_mesh, of_hulls);
        }
    }
}

/// D424 for chunks by file and by square: one that is stopped keeps the points that it owns,
/// so that a triangle whose first corner is among them is not written. Runs that stop what
/// the others do not have each triangle of the run of all chunks once together, in one file
/// and in one for each chunk, and so it is with what the hulls cover. The files overlap,
/// without points in common and with them.
#[test]
fn runs_that_stop_complementary_chunks_write_each_triangle_once() {
    let mut r = Random::new(4240);
    let of_box = |[west, south, east, north]: [i32; 4]| {
        json!({"algoname": "stop_if", "condition": "outside_bbox",
            "xmin": west, "ymin": south, "xmax": east, "ymax": north})
    };
    // The files from one place to another. They begin at 0, 20 and 40 m and end at 60, 80
    // and 100 m: the box stops those that begin east of it, and the index those before.
    let of_files = |from: usize, to: usize| {
        let east = [15, 35, 200][to];
        let below = json!({"algoname": "stop_if", "condition": "chunk_id_below",
            "index": from + 1});
        vec![below, of_box([-50, -50, east, 200])]
    };
    let by_file = [
        vec![(0, 0), (1, 2)],
        vec![(0, 1), (2, 2)],
        vec![(0, 0), (1, 1), (2, 2)],
    ];
    // The squares have their edges at multiples of 40 m. There is a row more for a point on
    // the southern edge of the catalog, which belongs to the square south of it.
    let by_square = [
        vec![[-50, -50, 40, 200], [40, -50, 200, 200]],
        vec![[-50, -50, 200, 80], [-50, 80, 200, 200]],
        vec![
            [-50, -50, 40, 40],
            [40, -50, 200, 40],
            [-50, 40, 40, 200],
            [40, 40, 200, 200],
        ],
    ];
    for shares in [false, true] {
        let dir = Dir::new();
        let mut points: [Vec<[i32; 3]>; 3] = Default::default();
        // The first file that has a point at a place.
        let mut first = std::collections::HashMap::new();
        for number in 0..360 {
            let file = number % 3;
            let mut below = |most: u32| r.below(most) as i32;
            let point = [2000 * file as i32 + below(6001), below(10_001), below(3000)];
            let is_shared = shares && below(3) == 0;
            for (of, points) in points.iter_mut().enumerate() {
                let west = 2000 * of as i32;
                let is_in = (west..=west + 6000).contains(&point[0]);
                if of == file || is_shared && is_in {
                    points.push(point);
                    let place = [point[0], point[1]].map(|v| i64::from(v) * 1000);
                    let known = first.entry(place).or_insert(of);
                    *known = of.min(*known);
                }
            }
        }
        let files: Vec<String> = (points.iter().enumerate())
            .map(|(k, points)| write_las(&dir, &format!("{k}.las"), points))
            .collect();
        is_well(&ran_over(
            &files,
            &json!({"chunk": 1000}),
            &both(&dir, 0.0, "Z"),
            2,
        ));
        let one = read(&dir).0;
        // The stops of each run, and whether its chunks own a place.
        type Owns<'a> = Box<dyn Fn([i64; 2]) -> bool + 'a>;
        type Part<'a> = (Vec<Value>, Owns<'a>);
        let first = &first;
        let files_of = |&(from, to): &(usize, usize)| -> Part<'_> {
            let owns = move |place| (from..=to).contains(&first[&place]);
            (of_files(from, to), Box::new(owns))
        };
        let squares_of = |&b: &[i32; 4]| -> Part<'_> {
            let [west, south, east, north] = b.map(|v| i64::from(v) * 100_000);
            let owns = move |[x, y]: [i64; 2]| west <= x && x < east && south < y && y <= north;
            (vec![of_box(b)], Box::new(owns))
        };
        let mut splits: Vec<(Value, Vec<Part<'_>>)> = Vec::new();
        for buffer in [200, 10] {
            let by_file = by_file.iter().map(|split| split.iter().map(files_of));
            let catalog = json!({"buffer": buffer});
            splits.extend(by_file.map(|parts| (catalog.clone(), parts.collect())));
            let by_square = by_square.iter().map(|split| split.iter().map(squares_of));
            let catalog = json!({"buffer": buffer, "chunk": 40});
            splits.extend(by_square.map(|parts| (catalog.clone(), parts.collect())));
        }
        for (catalog, parts) in &splits {
            for is_split in [false, true] {
                if is_split && catalog["buffer"] == 10 {
                    continue;
                }
                // The files of a run with these stops, by their names.
                let runs = |stops: &[Value]| {
                    let mut before: Option<Vec<(String, String)>> = None;
                    for threads in [1, 8] {
                        let out = Dir::new();
                        let mut stages = both(&out, 0.0, "Z");
                        if is_split {
                            stages[0]["output"] = out.text("mesh*.geojson").into();
                            stages[1]["output"] = out.text("hulls*.geojson").into();
                        }
                        let mut all = stops.to_vec();
                        all.extend(stages.as_array().unwrap().iter().cloned());
                        is_well(&ran_over(&files, catalog, &all.into(), threads));
                        let names = out.names().into_iter();
                        let made = names.map(|name| (name.clone(), out.read(&name)));
                        let made: Vec<_> = made.collect();
                        assert_eq!(*before.get_or_insert_with(|| made.clone()), made);
                    }
                    before.unwrap()
                };
                let gives = |made: &[(String, String)]| {
                    let of = |what: &str| -> Vec<Value> {
                        let of = made.iter().filter(|(name, _)| name.starts_with(what));
                        of.flat_map(|(_, text)| features(text)).collect()
                    };
                    (of("mesh"), of("hulls"))
                };
                let whole = runs(&[]);
                let (mesh, hulls) = gives(&whole);
                let (expected, of_mesh, of_hulls) = read_of(&mesh, &hulls);
                assert_eq!(of_mesh, of_hulls);
                if catalog["buffer"] == 200 {
                    assert_eq!(expected, one, "{catalog}");
                }
                let (mut triangles, mut outlines) = (Vec::new(), Vec::new());
                let mut names = Vec::new();
                for (stops, owns) in parts {
                    let made = runs(stops);
                    let (mesh, hulls) = gives(&made);
                    let (found, of_mesh, of_hulls) = read_of(&mesh, &hulls);
                    assert_eq!(of_mesh, of_hulls);
                    let is_own = |t: &&Vec<[i64; 3]>| {
                        let [x, y, _] = *t.iter().min().unwrap();
                        owns([x, y])
                    };
                    assert!(found.len() > 30, "{catalog}: {}", found.len());
                    assert!(
                        found.iter().eq(expected.iter().filter(is_own)),
                        "{catalog} {shares} {is_split}: {}",
                        found.len()
                    );
                    triangles.extend(found);
                    outlines.extend(hulls);
                    if is_split {
                        // The file of a chunk does not go by the others.
                        assert!(made.iter().all(|file| whole.contains(file)));
                        names.extend(made.into_iter().map(|(name, _)| name));
                    }
                }
                triangles.sort_unstable();
                assert!(triangles == expected, "{catalog} {shares} {is_split}");
                let sorted = |all: &[Value]| {
                    let mut all: Vec<_> = all.iter().map(Value::to_string).collect();
                    all.sort_unstable();
                    all
                };
                assert_eq!(sorted(&outlines), sorted(&hulls), "{catalog}");
                if is_split {
                    names.sort_unstable();
                    assert!(names.iter().eq(whole.iter().map(|(name, _)| name)));
                }
            }
        }
    }
}

/// D437: a stop between two stages that write triangles would need two owners of a point,
/// and is refused where a query that goes on reads points of the one that is stopped, for
/// its buffer too: whatever the stages are, when the later one writes a file of the run.
#[test]
fn a_stop_between_two_writers_of_triangles_is_refused() {
    let overlap = rectangles([20, 20, 60, 70], [40, 30, 90, 80]);
    for kinds in WRITERS {
        for endings in [["", ""], ["*", ""]] {
            let error = Stopped::new(kinds, endings)
                .run(&overlap, 2, 1)
                .unwrap_err();
            for part in [
                "stops a query between",
                kinds[1],
                "Put it before",
                "two runs",
            ] {
                assert!(error.contains(part), "{part}: {error}");
            }
        }
        // It stops no query.
        Stopped::new(kinds, ["", ""]).run(&overlap, 1, 1).unwrap();
        // Queries that lie 0.4 m apart share triangles, and as far as the buffer reaches.
        for east in [60.4, 89.0] {
            let apart = rectangles([20.0, 20.0, 60.0, 60.0], [east, 20.0, 140.0, 60.0]);
            Stopped::new(kinds, ["", ""]).run(&apart, 2, 1).unwrap_err();
        }
    }
    let run = |reader| Stopped::new(WRITERS[0], ["", ""]).run(&reader, 2, 1);
    run(discs(48)).unwrap_err();
    run(disc_and_rectangle(82)).unwrap_err();
}

/// D437: a run whose later file misses no triangle is not refused, and the file is that of a
/// run whose stop is before both stages: with queries of which none reads points of the
/// other, though boxes around them touch, and with a file for each query (D423).
#[test]
fn a_stop_between_two_writers_that_misses_nothing_runs() {
    let overlap = rectangles([20, 20, 60, 70], [40, 30, 90, 80]);
    let apart = rectangles([20, 20, 60, 60], [91, 20, 140, 60]);
    for kinds in WRITERS {
        for (reader, endings) in [
            (&apart, ["", ""]),
            (&discs(55), ["", ""]),
            (&disc_and_rectangle(87), ["", ""]),
            (&overlap, ["", "*"]),
            (&overlap, ["*", "*"]),
        ] {
            let stopped = Stopped::new(kinds, endings);
            let found = stopped.run(reader, 2, 1).unwrap();
            assert!(found.len() == 1 && found[0].len() > 500, "{found:?}");
            assert!(
                found == stopped.run(reader, 2, 0).unwrap(),
                "{kinds:?} {reader}"
            );
        }
    }
}

/// D437: a stop behind the last stage that writes triangles is none between them.
#[test]
fn a_stop_behind_the_writers_of_triangles_runs() {
    let overlap = rectangles([20, 20, 60, 70], [40, 30, 90, 80]);
    for kinds in WRITERS {
        let stopped = Stopped::new(kinds, ["", ""]);
        let behind = stopped.run(&overlap, 2, 2).unwrap();
        assert!(behind == stopped.run(&overlap, 1, 1).unwrap(), "{kinds:?}");
    }
}

const WRITERS: [[&str; 2]; 3] = [
    ["triangulate", "triangulate"],
    ["triangulate", "hulls"],
    ["hulls", "triangulate"],
];

fn rectangles<T: Copy + Into<f64>>(a: [T; 4], b: [T; 4]) -> Value {
    let of = |k: usize| [a[k].into(), b[k].into()];
    json!({"algoname": "reader", "xmin": of(0), "ymin": of(1), "xmax": of(2), "ymax": of(3)})
}

/// Two discs of 20 m whose middles lie so far apart along each axis.
fn discs(apart: i32) -> Value {
    let at = [40, 40 + apart];
    json!({"algoname": "reader", "xcenter": at, "ycenter": at, "radius": [20, 20]})
}

/// A disc of 20 m, and a rectangle north-east of it from this X and Y on.
fn disc_and_rectangle(from: i32) -> Value {
    json!({"algoname": "reader", "xcenter": [40], "ycenter": [40], "radius": [20],
        "xmin": [from], "ymin": [from], "xmax": [140], "ymax": [140]})
}

/// Runs with two stages that write triangles, the files of each named with an ending.
struct Stopped {
    kinds: [&'static str; 2],
    endings: [&'static str; 2],
    dir: Dir,
    file: String,
}

impl Stopped {
    fn new(kinds: [&'static str; 2], endings: [&'static str; 2]) -> Self {
        let (mut r, dir) = (Random::new(437), Dir::new());
        let mut some = || [r.below(16_001), r.below(16_001), r.below(500)].map(|v| v as i32);
        let points: Vec<_> = (0..1500).map(|_| some()).collect();
        let file = write_las(&dir, "all.las", &points);
        Self {
            kinds,
            endings,
            dir,
            file,
        }
    }

    /// What the files of the second stage hold when the queries below an index are stopped
    /// at this place among the two; or why there is no plan.
    fn run(&self, reader: &Value, below: i64, at: usize) -> Result<Vec<String>, String> {
        let mesh = json!({"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z"});
        let mut stages = Vec::new();
        for (number, (kind, ending)) in self.kinds.iter().zip(self.endings).enumerate() {
            let mut stage = match *kind {
                "hulls" => json!({"algoname": "hulls", "connect": "of"}),
                _ => mesh.clone(),
            };
            stage["output"] = self.dir.text(&format!("{number}{ending}.geojson")).into();
            stages.push(stage);
        }
        let stop = json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": below});
        stages.insert(at, stop);
        let catalog = json!({"algoname": "build_catalog", "files": [self.file], "buffer": 30});
        let mut of_hulls = mesh;
        of_hulls["uid"] = "of".into();
        stages.splice(0..0, [catalog, reader.clone(), of_hulls]);
        let of_second = || {
            let names = self.dir.names().into_iter();
            names.filter(|name| name.starts_with('1'))
        };
        of_second().for_each(|name| std::fs::remove_file(self.dir.0.join(name)).unwrap());
        let input = Input::of(json!({ "pipeline": stages }).to_string().as_bytes());
        let plan = input.try_plan().map_err(|e| e.to_string())?;
        assert_eq!(plan.chunks().len(), 2);
        let files = no_files();
        is_well(&run(Engine::new(&plan).unwrap(), &pool(2), &files, |_| {}));
        let read = |name| std::fs::read_to_string(self.dir.0.join(name)).unwrap();
        Ok(of_second().map(read).collect())
    }
}

/// A lake at the edge of two files: the triangles across it have corners that a chunk does
/// not read with a small buffer, and are missing. The warning says so, and with the buffer
/// that it asks for all are there (ST-11).
#[test]
fn a_lake_at_an_edge_is_told() {
    let mut r = Random::new(11);
    let dir = Dir::new();
    let files: Vec<String> = (0..2)
        .map(|file| {
            let mut points = Vec::new();
            while points.len() < 4000 {
                let point = [0, 1, 2].map(|_| r.below(10_001) as i32);
                let point = [point[0] + 10_000 * file, point[1], point[2] / 10];
                let [x, y] = [point[0] - 10_000, point[1] - 5000].map(f64::from);
                if x.hypot(y) > 4500.0 {
                    points.push(point);
                }
            }
            write_las(&dir, &format!("{file}.las"), &points)
        })
        .collect();
    let stages = both(&dir, 0.0, "Z");
    let of = |catalog: Value| {
        let ended = ran_over(&files, &catalog, &stages, 2);
        is_well(&ended);
        (read(&dir), format!("{:?}", ended.report))
    };
    let (all, _) = of(json!({"chunk": 1000}));
    let (few, report) = of(json!({}));
    assert!(few.1 < all.1 && few.0.len() < all.0.len());
    assert!(report.contains("triangles can be missing at "), "{report}");
    assert!(
        report.contains("each chunk read the points up to 20 around it"),
        "{report}"
    );
    let (wide, report) = of(json!({"buffer": 200}));
    assert_eq!(wide, all);
    assert!(!report.contains("can be missing"), "{report}");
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
        .matches("each chunk read the points up to 20 around it")
        .count();
    assert_eq!(told, 2, "{report}");
}

/// The outline is counted once its sides are known, before it is made (EN-24): 220 bytes a
/// side.
#[test]
fn an_outline_is_counted_in_the_memory_of_its_chunk() {
    let dir = Dir::new();
    let stages = json!([
        {"algoname": "triangulate", "uid": "t", "max_edge": 15, "use_attribute": "Z"},
        {"algoname": "filter", "filter": "Z < 0"},
        {"algoname": "hulls", "connect": "t", "output": dir.text("hulls.geojson")},
        {"algoname": "filter", "filter": "Z < 0"},
    ]);
    let input = Input::new(&tiles(), &json!({"chunk": 1000}), &stages);
    let plan = input.plan();
    let counted = Mutex::new(Vec::new());
    let call = |name: &'static str, chunk: Option<&lasrust_engine::engine::StageChunk<'_>>| {
        if name == "end" {
            counted
                .lock()
                .unwrap()
                .push(chunk.unwrap().runner().counted());
        }
        Ok(())
    };
    let files = no_files();
    let engine = hooked(&plan, Needs::default(), &call);
    is_well(&run(engine, &pool(1), &files, |_| {}));
    let hulls = features(&dir.read("hulls.geojson"));
    let rings = polygons(&hulls).into_iter().flatten();
    let sides: usize = rings.map(|ring| ring.as_array().unwrap().len() - 1).sum();
    let [before, after] = counted.into_inner().unwrap()[..] else {
        panic!("two stages end")
    };
    assert!(
        sides > 20 && after - before >= 220 * sides as u64,
        "{sides}: {before} {after}"
    );
}

/// What an outline takes is in no estimate: a chunk that it takes beyond the memory is told
/// with the option that makes so many sides (EN-22), and one that has room is not.
#[test]
fn an_outline_beyond_the_memory_is_told() {
    let mut r = Random::new(22);
    let dir = Dir::new();
    // Two metres apart in the mean.
    let points: Vec<_> = (0..2500)
        .map(|_| [r.below(10_001), r.below(10_001), 0].map(|v| v as i32))
        .collect();
    let file = [write_las(&dir, "a.las", &points)];
    let input = |max_edge: f64| {
        let stages = json!([
            {"algoname": "triangulate", "uid": "t", "max_edge": max_edge,
             "use_attribute": "Z"},
            {"algoname": "filter", "filter": "Z < 0"},
            {"algoname": "hulls", "connect": "t", "output": dir.text("hulls.geojson")},
            {"algoname": "filter", "filter": "Z < 0"},
        ]);
        Input::new(&file, &json!({}), &stages)
    };
    let of = |max_edge: f64, budget: u64| {
        let input = input(max_edge);
        let plan = input.plan();
        let counted = Mutex::new(Vec::new());
        let call = |name: &'static str, chunk: Option<&lasrust_engine::engine::StageChunk<'_>>| {
            if name == "end" {
                let counted_with = chunk.unwrap().runner().counted();
                counted.lock().unwrap().push(counted_with);
            }
            Ok(())
        };
        let files = no_files();
        let engine = hooked(&plan, Needs::default(), &call);
        let ended = run(engine, &pool(1), &files, |settings| {
            settings.budget = budget;
        });
        is_well(&ended);
        let [before, after] = counted.into_inner().unwrap()[..] else {
            panic!("two stages end")
        };
        let memory = outlook(&plan, budget).chunk_memory;
        (before, after, memory, format!("{:?}", ended.report))
    };
    let told = "the outline of the triangles took chunk 0 to ";
    let (before, after, memory, report) = of(1.5, 1 << 32);
    assert!(after - before > 100_000, "{before} {after}");
    assert!(!report.contains(told), "{report}");
    assert!(after <= memory, "{after} {memory}");
    // The budget that leaves room for the chunk and for half of its outline.
    let small = input(1.5);
    let plan = small.plan();
    let left = |budget| outlook(&plan, budget).chunk_memory;
    let (mut less, mut budget) = (0_u64, 1 << 32);
    while budget - less > 1 {
        let middle = u64::midpoint(less, budget);
        match left(middle) < u64::midpoint(before, after) {
            true => less = middle,
            false => budget = middle,
        }
    }
    let (before, after, memory, report) = of(1.5, budget);
    assert!(
        before <= memory && memory < after,
        "{before} {after} {memory}"
    );
    assert!(report.contains(told), "{report}");
    assert!(
        report.contains("a `max_edge` that is not much longer"),
        "{report}"
    );
    // The hull of all points has few sides.
    let (_, after, memory, report) = of(0.0, budget);
    assert!(after <= memory, "{after} {memory}");
    assert!(!report.contains(told), "{report}");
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
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_the_triangles_are_those_of_lasr() {
    let points = std::env::var("LASRUST_DATA").expect("LASRUST_DATA is not set");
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

/// What a run with this budget would have.
fn outlook(plan: &ReadPlan<'_>, budget: u64) -> Outlook {
    let run = RunKind {
        budget,
        keep_going: false,
    };
    Outlook::new(plan, run, 1).unwrap()
}
