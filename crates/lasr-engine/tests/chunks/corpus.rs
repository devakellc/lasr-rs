//! The cases of the plan's P2a-3 row against their golden files.

use std::path::PathBuf;

use lasr_core::PointCloud;
use lasr_engine::pipeline::{self, Operation, Pipeline};
use lasr_engine::plan::{Buffer, Chunks, Core, Cutting, Place, Source, Standing};
use lasr_io::Catalog;
use serde_json::{Value, json};

use super::golden;
use super::made::{Made, byte_sources, places};

/// The document of a case, its placeholders replaced.
fn document(id: &str) -> Pipeline {
    let folder = if id.starts_with("hw_") {
        "handwritten/"
    } else {
        ""
    };
    let path = golden::path(&format!("tests/corpus/{folder}{id}.json"));
    let quoted = |path: PathBuf| {
        let text = json!(path.to_str().unwrap()).to_string();
        text[1..text.len() - 1].to_owned()
    };
    let mut text = std::fs::read_to_string(path).unwrap();
    text = text.replace("@TESTDATA@", &quoted(golden::path("tests/data")));
    if text.contains("@DATA@") {
        let data = std::env::var_os("LASR_RS_DATA").expect("LASR_RS_DATA");
        text = text.replace("@DATA@", &quoted(data.into()));
    }
    pipeline::read(text.as_bytes()).unwrap().pipeline
}

/// A run of a case: its sources and its chunks.
struct Run {
    catalog: Catalog,
    chunks: Chunks,
}

impl Run {
    fn of(id: &str) -> Self {
        let pipeline = document(id);
        let options = pipeline.catalog();
        let queries = pipeline.stages().iter().find_map(|s| match s.operation() {
            Operation::Reader(queries) => Some(&queries[..]),
            _ => None,
        });
        let catalog = Catalog::build(&options.files, &byte_sources()).unwrap();
        let cutting = Cutting {
            chunk: options.chunk,
            queries: queries.unwrap(),
            noprocess: options.noprocess.as_deref(),
            buffer: Buffer::new(options.buffer, []).unwrap(),
        };
        let sources = catalog.sources().iter().map(Source::of).collect();
        let chunks = Chunks::new(sources, &cutting).unwrap();
        assert_eq!(chunks.bounds(), catalog.bounds());
        Self { catalog, chunks }
    }

    /// The points that each chunk owns, and those in its closed core region,
    /// which are what lasR counts (V1). Files are read once, and octrees for
    /// the region of each chunk.
    fn count(&self) -> [Vec<usize>; 2] {
        let sources = self.catalog.sources();
        let made: Vec<Made> = sources.iter().map(Made::open).collect();
        let mut kept: Vec<Option<Vec<PointCloud>>> = made.iter().map(|_| None).collect();
        let (mut core, mut closed) = (Vec::new(), Vec::new());
        for chunk in self.chunks.iter() {
            let (mut owned, mut inside) = (0, 0);
            for source in chunk.sources() {
                let made = &made[source.index];
                let test = chunk.test(source.index, made.scaling());
                let region = chunk.region(source.index);
                let read;
                let clouds = if let Made::Las(_) = made {
                    kept[source.index].get_or_insert_with(|| made.read(None))
                } else {
                    read = made.read(region);
                    &read
                };
                let mut places_ = Vec::new();
                for cloud in clouds {
                    test.places(cloud.x(), cloud.y(), &mut places_);
                    owned += places_.iter().filter(|&&p| p == Place::Core).count();
                    if let Core::Rectangle(b) = chunk.core() {
                        let within = |&(x, y): &(f64, f64)| {
                            b.xmin() <= x && x <= b.xmax() && b.ymin() <= y && y <= b.ymax()
                        };
                        inside += places(cloud).iter().filter(|p| within(p)).count();
                    }
                }
            }
            core.push(owned);
            closed.push(inside);
        }
        [core, closed]
    }

    fn names(&self) -> Vec<String> {
        self.chunks.iter().map(|c| c.name().to_owned()).collect()
    }
}

/// The counts of a case, for chunks whose area is that of lasR: those of the
/// golden file, unless `expected` gives those of the specification, which a
/// deviation of the case must then name. Gives the run and its counts.
fn agrees(id: &str, expected: Option<&[usize]>) -> (Run, [Vec<usize>; 2]) {
    let case = golden::Manifest::load().case(id);
    let result = case.result();
    let of_lasr = result.as_array().unwrap();
    let summary = of_lasr.iter().find_map(|r| r.get("summary")).unwrap();
    let run = Run::of(id);

    // OQ-15, which D192 answered as lasR does.
    let area: f64 = run.chunks.iter().map(|c| c.core().area()).sum();
    let golden_area = summary["area"].as_f64().unwrap();
    assert!(
        (area - golden_area).abs() <= 1e-9 * golden_area,
        "{id}: {area} for {golden_area}"
    );

    let counts = run.count();
    let of_lasr: Vec<usize> = match summary["metrics"]["count"].as_array() {
        Some(row) => row.iter().map(|v| v.as_f64().unwrap() as usize).collect(),
        None => panic!("{id} counts nothing"),
    };
    let differs = case.names("/0/summary/metrics/count") || id.starts_with("hw_");
    match expected {
        Some(expected) => {
            assert!(differs, "{id}: no deviation");
            assert_eq!(counts[0], expected, "{id}");
        }
        None => assert_eq!(counts[0], of_lasr, "{id}"),
    }
    assert_eq!(of_lasr.len(), counts[0].len(), "{id}");
    (run, counts)
}

fn golden_counts(id: &str) -> Vec<usize> {
    let result = golden::Manifest::load().case(id).result();
    let row = result[0]["summary"]["metrics"]["count"].as_array().unwrap();
    row.iter()
        .map(|v: &Value| v.as_f64().unwrap() as usize)
        .collect()
}

#[test]
fn chunks_of_the_small_fixtures() {
    agrees("summarise_copc_chunks", None);
    agrees("summarise_copc_buffer", None);
    agrees("summarise_scales_chunks", Some(&[13, 30, 12]));
    agrees("summarise_scales_y_chunks", Some(&[11, 30, 14]));
    agrees("summarise_l_shape_chunks", Some(&[64, 65, 1, 66]));
    agrees("summarise_stale_bounds_chunks", Some(&[33, 27, 21, 19]));
    agrees("summarise_strays_chunks", Some(&[16, 18]));
    // By file, a point is of its file (V13).
    let (run, _) = agrees("summarise_edges_tiles", Some(&[113, 112]));
    assert_eq!(run.names(), ["west", "east"]);
    // The boxes of the VPC decide (D190), which are not those of the files.
    let (run, _) = agrees("summarise_edges_vpc", Some(&[113, 112]));
    let widths = run.chunks.iter().map(|c| c.core().area());
    assert_eq!(widths.collect::<Vec<_>>(), [10_000.0, 10_000.0]);
    agrees("summarise_overlapping_files", Some(&[100; 11]));
}

/// `summarise_ept_chunks` and `summarise_ept_buffer`: 73,403 points, each in
/// one chunk, and in the closed boxes of the chunks what lasR counts: 13 points
/// twice (V1), and not the 7 outside `boundsConforming` (V28).
#[test]
fn chunks_of_an_ept_dataset() {
    for id in ["summarise_ept_chunks", "summarise_ept_buffer"] {
        let run = Run::of(id);
        let [core, closed] = run.count();
        assert_eq!(closed, golden_counts(id), "{id}");
        assert_eq!(core.iter().sum::<usize>(), 73_403, "{id}");
        assert_eq!(closed.iter().sum::<usize>(), 73_403 + 13 - 7, "{id}");
        assert_eq!(run.names()[0], "ept_0");
        assert_eq!(run.names()[15], "ept_15");
    }
}

/// Of the four points of `near.las` outside its box, two are owned, one lies
/// in a square that was left out and one in that of the other file (DM-24);
/// UserData says which.
#[test]
fn strays_are_owned_or_lost() {
    let run = Run::of("summarise_strays_chunks");
    let [near, _] = run.catalog.sources() else {
        panic!("two files")
    };
    let bounds = near.bounds();
    let mut found = Vec::new();
    for cloud in Made::open(near).read(None) {
        let roles = golden::attribute_floats(&cloud, "UserData").unwrap();
        for ((x, y), role) in places(&cloud).into_iter().zip(roles) {
            let standing = run.chunks.standing(0, x, y);
            let inside = bounds.xmin() <= x
                && x <= bounds.xmax()
                && bounds.ymin() <= y
                && y <= bounds.ymax();
            assert_eq!(inside, role == 0.0);
            if inside {
                assert_eq!(standing, Standing::Owned);
            } else {
                found.push((role, standing));
            }
        }
    }
    let (owned, lost) = (Standing::Owned, Standing::Lost);
    assert_eq!(
        found,
        [(1.0, owned), (1.0, owned), (2.0, lost), (3.0, lost)]
    );
}

/// The names of the files that lasR wrote, one for each chunk.
fn named_as_lasr(id: &str, ending: &str) {
    let case = golden::Manifest::load().case(id);
    let files = case.files.iter().map(|f| f.trim_end_matches(".json"));
    let mut expected: Vec<&str> = files.filter_map(|f| f.strip_suffix(ending)).collect();
    expected.sort_unstable();
    expected.dedup();
    let mut names = Run::of(id).names();
    names.sort_unstable();
    assert_eq!(names, expected, "{id}");
}

#[test]
fn names_of_the_small_fixtures() {
    named_as_lasr("rasterize_cell_lines_per_chunk", "_count.tif");
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_chunks() {
    // 102 points on chunk lines, which lasR counts twice (V1).
    let run = Run::of("summarise_grid_chunks");
    let [core, closed] = run.count();
    assert_eq!(closed, golden_counts("summarise_grid_chunks"));
    let all = run.catalog.point_count().unwrap() as usize;
    assert_eq!(core.iter().sum::<usize>(), all);
    assert_eq!(closed.iter().sum::<usize>(), all + 102);

    let (run, _) = agrees("reader_circles", None);
    // The third circle meets no file.
    assert_eq!(run.names(), ["Topography_0", "Topography_1"]);
    assert_eq!(run.chunks.missed().len(), 1);
    assert_eq!(run.chunks.missed()[0].index, 2);
    let (run, _) = agrees("reader_circles_covering", None);
    let cores: Vec<Core> = run.chunks.iter().map(|c| c.core()).collect();
    assert!(
        matches!(cores[..], [Core::Rectangle(b), Core::Disc { .. }] if b == run.catalog.bounds())
    );
    let (run, _) = agrees("query_circle_two_tiles", None);
    assert_eq!(run.names(), ["bcts_3_0"]);
    let (run, _) = agrees("query_rectangle_two_tiles", None);
    assert_eq!(run.names(), ["bcts_4_0"]);
    // V45: each query against its own shape.
    let id = "hw_reader_circles_and_rectangles";
    agrees(id, Some(&[1108, 67, 317, 654]));
    let (run, _) = agrees("processing_noprocess", None);
    let indexes: Vec<usize> = run.chunks.iter().map(|c| c.index()).collect();
    assert_eq!(indexes, [0, 3]);
    assert_eq!(run.names(), ["bcts_1", "bcts_4"]);

    named_as_lasr("write_las_per_chunk", ".laz");
    // Named `{XCENTER}_{YMIN}` of the core regions (EN-34).
    let case = golden::Manifest::load().case("rasterize_tags");
    for chunk in Run::of("rasterize_tags").chunks.iter() {
        let core = chunk.core().bounds().unwrap();
        let name = {
            let centre = f64::midpoint(core.xmin(), core.xmax());
            format!("count_{centre:.0}_{:.0}.tif.json", core.ymin())
        };
        assert!(case.files.contains(&name), "{name} of {:?}", case.files);
    }
}
