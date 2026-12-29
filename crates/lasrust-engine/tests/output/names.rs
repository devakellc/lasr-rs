//! The names of files against those of lasR, for the cases of the corpus that
//! write a file for each chunk (`tests/golden/*/result.json`).

use std::path::Path;

use lasrust_core::BoundingBox;
use lasrust_engine::output::{ChunkTags, Claims, OutputName};
use serde_json::Value;

fn load(relative: &str) -> Value {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = root.join(relative);
    let text = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_slice(&text).unwrap()
}

/// The names, in chunk order, of an output over these chunks. Nothing is
/// written: the directory `@OUT@` of the corpus does not exist.
fn expanded(output: &str, chunks: &[(String, BoundingBox)]) -> Vec<String> {
    let name = OutputName::new("stage", output).unwrap();
    assert!(name.is_per_chunk());
    let mut claims = Claims::new([]).unwrap();
    let mut claim = |(index, (name_of, core)): (usize, &(String, BoundingBox))| {
        let chunk = ChunkTags {
            index,
            name: name_of,
            core: *core,
        };
        let path = claims.claim(&name, Some(&chunk)).unwrap();
        path.name().to_owned()
    };
    chunks.iter().enumerate().map(&mut claim).collect()
}

/// The output with a tag of a case and the files that lasR lists for it.
fn case(name: &str) -> (Value, String, Vec<String>) {
    let mut corpus = load(&format!("tests/corpus/{name}.json"));
    let stages = corpus["pipeline"].as_array().unwrap();
    let outputs = stages.iter().filter_map(|stage| stage["output"].as_str());
    let tagged: Vec<&str> = outputs.filter(|o| o.contains(['*', '{'])).collect();
    assert_eq!(tagged.len(), 1, "{name}");
    let output = tagged[0].to_owned();
    let result = load(&format!("tests/golden/{name}/result.json"));
    let writers = result.as_array().unwrap().iter();
    let files: Vec<&Value> = writers
        .filter_map(|e| e.get("write_las").or(e.get("rasterize")))
        .collect();
    assert_eq!(files.len(), 1, "{name}");
    let files = files[0].as_array().unwrap().iter();
    let files = files.map(|f| f.as_str().unwrap().to_owned()).collect();
    (corpus["pipeline"][0].take(), output, files)
}

fn anywhere() -> BoundingBox {
    BoundingBox::new(0.0, 0.0, 1.0, 1.0).unwrap()
}

#[test]
fn files_of_by_file_chunks_are_those_of_lasr() {
    for name in [
        "formats_write_las",
        "formats_write_laz",
        "processing_nested",
        "rasterize_ept_per_chunk",
        "rasterize_per_chunk",
        "write_las_drop_buffer",
        "write_las_independent_files",
        "write_las_keep_buffer",
        // These two leave out chunks without points.
        "write_las_buffer_only_chunk",
        "write_las_per_chunk_empty",
    ] {
        let (catalog, output, files) = case(name);
        // The names of DM-17.
        let sources = catalog["files"].as_array().unwrap().iter();
        let chunks: Vec<_> = sources
            .map(|file| Path::new(file.as_str().unwrap()).file_stem().unwrap())
            .map(|stem| (stem.to_str().unwrap().to_owned(), anywhere()))
            .collect();
        let made = expanded(&output, &chunks);
        if ["write_las_buffer_only_chunk", "write_las_per_chunk_empty"].contains(&name) {
            assert!(!files.is_empty());
            let last = &made[made.len() - files.len()..];
            assert_eq!(last, files, "{name}");
        } else {
            assert_eq!(made, files, "{name}");
        }
    }
}

#[test]
fn files_of_grid_and_query_chunks_are_those_of_lasr() {
    let cells: Vec<String> = (0..9).map(|i| format!("cell_lines_{i}")).collect();
    let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
    for (name, chunks) in [
        (
            "write_las_per_chunk",
            &["bcts_4_0", "bcts_3_1", "bcts_2_2", "bcts_1_3"][..],
        ),
        ("rasterize_cell_lines_per_chunk", &cells),
        ("query_circle_two_tiles", &["bcts_3_0"]),
        ("query_rectangle_two_tiles", &["bcts_4_0"]),
    ] {
        let (_, output, files) = case(name);
        let chunks: Vec<_> = (chunks.iter())
            .map(|c| ((*c).to_owned(), anywhere()))
            .collect();
        assert_eq!(expanded(&output, &chunks), files, "{name}");
    }
}

/// `count_{XCENTER}_{YMIN}.tif` over squares of 300 m cut at the box of the
/// catalog, which the VPC of the same tiles gives.
#[test]
fn tags_of_coordinates_are_those_of_lasr() {
    let (catalog, output, files) = case("rasterize_tags");
    let size = catalog["chunk"].as_f64().unwrap();
    let vpc = load("tests/data/lasr/bcts/bcts.vpc");
    let boxes: Vec<Vec<f64>> = (vpc["features"].as_array().unwrap().iter())
        .map(|f| f["properties"]["proj:bbox"].as_array().unwrap())
        .map(|b| b.iter().map(|v| v.as_f64().unwrap()).collect())
        .collect();
    let least = |i: usize| boxes.iter().map(|b| b[i]).fold(f64::INFINITY, f64::min);
    let most = |i: usize| boxes.iter().map(|b| b[i]).fold(f64::NEG_INFINITY, f64::max);
    let (xmin, ymin, xmax, ymax) = (least(0), least(1), most(3), most(4));
    let mut chunks = Vec::new();
    let mut top = (ymax / size).ceil() * size;
    while top > ymin {
        let bottom = top - size;
        let core = BoundingBox::new(xmin, bottom.max(ymin), xmax, top.min(ymax)).unwrap();
        chunks.push((format!("chunk_{}", chunks.len()), core));
        top = bottom;
    }
    assert_eq!(expanded(&output, &chunks), files);
}

/// The extension of a vector output says its format (IO-61), in any letters and behind tags.
#[test]
fn names_of_vector_files_end_with_a_format() {
    for name in [
        "tops.geojson",
        "*_tops.GeoJSON",
        "a/{XMIN}.x.geojson",
        "tops.fgb",
        "tops_*.gpkg",
    ] {
        assert!(OutputName::of_vectors("stage", name).is_ok(), "{name}");
    }
    for name in ["tops.sqlite", "tops.shp", "tops", ".geojson", "a.geojson/b"] {
        let error = OutputName::of_vectors("stage", name)
            .unwrap_err()
            .to_string();
        assert!(error.contains("write .geojson (GeoJSON)"), "{error}");
        assert!(error.contains("stage"), "{error}");
    }
}
