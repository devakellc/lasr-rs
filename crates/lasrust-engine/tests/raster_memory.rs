//! That a run holds no more for the raster of a long, narrow chunk than its plan says
//! (EN-13, EN-23), counted by the allocator of this program: a raster is held in whole
//! tiles, of which such a chunk fills few. One test at a time: another would allocate
//! meanwhile.

#![cfg(not(miri))]

#[path = "../../lasrust-io/tests/golden/mod.rs"]
mod golden;
#[allow(dead_code)]
#[path = "engine/made.rs"]
mod made;

use std::sync::{Mutex, PoisonError};

use lasrust_engine::engine::{Engine, Outlook, RunKind};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::reads::WindowLimits;
use lasrust_engine::runner::Pool;
use peak_alloc::PeakAlloc;
use serde_json::{Value, json};

use made::{Dir, Input, pool, run};

#[global_allocator]
static ALLOCATOR: PeakAlloc = PeakAlloc;

const BUDGET: u64 = 1 << 30;

/// Held by the test that measures.
static MEASURES: Mutex<()> = Mutex::new(());

/// A LAS 1.2 file of points in centimetres, in a strip so many metres long and so many
/// centimetres wide.
fn strip(length: i32, width: i32) -> Vec<u8> {
    let points: Vec<[i32; 3]> = (0..=length)
        .flat_map(|x| [[100 * x, 0, x % 7], [100 * x, width, x % 5]])
        .collect();
    let mut bytes = vec![0; 227];
    bytes[..4].copy_from_slice(b"LASF");
    bytes[24..26].copy_from_slice(&[1, 2]);
    bytes[94..96].copy_from_slice(&227_u16.to_le_bytes());
    bytes[96..100].copy_from_slice(&227_u32.to_le_bytes());
    bytes[105..107].copy_from_slice(&20_u16.to_le_bytes());
    bytes[107..111].copy_from_slice(&(points.len() as u32).to_le_bytes());
    for axis in 0..3 {
        let values = || points.iter().map(|p| f64::from(p[axis]) * 0.01);
        let of = [
            (131 + 8 * axis, 0.01),
            (155 + 8 * axis, 0.0),
            (179 + 16 * axis, values().fold(f64::NEG_INFINITY, f64::max)),
            (187 + 16 * axis, values().fold(f64::INFINITY, f64::min)),
        ];
        for (at, value) in of {
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
    }
    for point in &points {
        point.iter().for_each(|v| bytes.extend(v.to_le_bytes()));
        bytes.extend([0, 0, 0b1001, 2, 0, 0, 0, 0]);
    }
    bytes
}

/// The most bytes that a run of these stages holds, and those that its plan says: of the
/// run and of its one chunk.
fn held(pool: &Pool, file: &str, stages: &Value) -> [u64; 2] {
    let input = Input::new(&[file.to_owned()], &json!({}), stages);
    let plan = input.plan();
    let kind = RunKind {
        budget: BUDGET,
        keep_going: false,
    };
    let outlook = Outlook::new(&plan, kind, 1).unwrap();
    // Also of a chunk that reads no point (D433).
    let mut window = plan.window(0, WindowLimits::default()).unwrap();
    let (_, estimate) = window.chunks.remove(0).unwrap();
    let of_chunk = estimate.memory + outlook.beside.of(estimate.reads.decoded);
    // The raster of the run is written when the chunk has gone.
    let said = outlook.run_memory + of_chunk.max(outlook.ending.memory);
    let files = OutputFiles::new(false, None).unwrap();
    let engine = Engine::new(&plan).unwrap();
    let before = ALLOCATOR.current_usage();
    ALLOCATOR.reset_peak_usage();
    let ended = run(engine, pool, &files, |settings| settings.budget = BUDGET);
    let most = (ALLOCATOR.peak_usage() - before) as u64;
    assert!(ended.error.is_none(), "{:?}", ended.message);
    [most, said]
}

/// What a run takes beside its plan, such as its lists, which no plan counts.
const BESIDE: u64 = 1 << 20;

/// 512 rows of cells and one more for the edge that lies on a line, 2,560 columns and one
/// more: two rows of six tiles, 1 MiB each.
#[test]
fn the_tiles_of_a_chunk_are_in_its_plan() {
    let _measures = MEASURES.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = Dir::new();
    let file = dir.text("lines.las");
    std::fs::write(&file, strip(640, 12_800)).unwrap();
    let raster = |name: &str| {
        json!([{"algoname": "rasterize", "res": 0.25, "method": "max",
            "output": dir.text(name)}])
    };
    // Its thread takes a little when it first looks for work.
    let pool = pool(1);
    held(&pool, &file, &raster("first.tif"));
    let [most, said] = held(&pool, &file, &raster("a_*.tif"));
    println!("{most} of {said}");
    assert!(most > 12 << 20, "{most}");
    assert!(most <= said + BESIDE, "{most} of {said}");
}

/// The estimate of a chain with a `pit_fill` is nearly twice what it holds here: the cells
/// that this looks at around a strip are many times its own, and are counted beside the
/// tiles, which come after them.
#[test]
#[ignore = "takes long unoptimised"]
fn large_fixtures_narrow_rasters_hold_no_more_than_their_plans_say() {
    let _measures = MEASURES.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = Dir::new();
    let file = dir.text("strip.las");
    // 40 tiles of 1 MiB in a row, of whose 512 rows a chunk has five.
    std::fs::write(&file, strip(5_120, 99)).unwrap();
    let raster = |method: Value, name: &str| {
        json!({"algoname": "rasterize", "uid": "r", "res": 0.25, "method": method,
            "output": dir.text(name)})
    };
    let mut plain = raster(json!("max"), "");
    plain.as_object_mut().unwrap().remove("output");
    let mut both = plain.clone();
    both["method"] = json!(["z_median", "z_mean"]);
    let mesh = json!({"algoname": "triangulate", "uid": "m", "max_edge": 0, "use_attribute": "Z"});
    let cases = [
        ("a run", json!([raster(json!("max"), "a.tif")])),
        ("chunks", json!([raster(json!("max"), "b_*.tif")])),
        ("a VRT", json!([raster(json!("max"), "c.vrt")])),
        (
            "bands",
            json!([raster(json!(["z_median", "z_mean"]), "d_*.tif")]),
        ),
        (
            "focal",
            json!([plain, {"algoname": "focal", "connect": "r", "size": 3, "fun": "mean",
                "output": dir.text("e_*.tif")}]),
        ),
        (
            "focal of bands",
            json!([both, {"algoname": "focal", "connect": "r", "size": 3, "fun": "mean",
                "output": dir.text("m_*.tif")}]),
        ),
        (
            "focal of triangles",
            json!([mesh, {"algoname": "rasterize", "uid": "r", "connect": "m", "res": 0.25},
                {"algoname": "focal", "connect": "r", "size": 3, "fun": "mean",
                    "output": dir.text("n_*.tif")}]),
        ),
        (
            "a chain",
            json!([plain,
                {"algoname": "focal", "connect": "r", "uid": "a", "size": 3, "fun": "mean",
                    "output": dir.text("j_*.tif")},
                {"algoname": "pit_fill", "connect": "a", "uid": "b",
                    "output": dir.text("k_*.tif")},
                {"algoname": "focal", "connect": "b", "size": 3, "fun": "max",
                    "output": dir.text("l_*.tif")}]),
        ),
        (
            "focal of a file",
            json!([{"algoname": "load_raster", "uid": "r", "file": dir.text("in.tif")},
                {"algoname": "focal", "connect": "r", "size": 3, "fun": "mean",
                    "output": dir.text("h_*.tif")}]),
        ),
        (
            "triangles",
            json!([mesh, {"algoname": "rasterize", "connect": "m", "res": 0.25,
                "output": dir.text("f_*.tif")}]),
        ),
        (
            "spikefree",
            json!([{"algoname": "spikefree", "res": 0.25, "freeze_distance": 1,
                "height_buffer": 0.5, "output": dir.text("g_*.tif")}]),
        ),
    ];
    // Its thread takes a little when it first looks for work.
    let pool = pool(1);
    held(&pool, &file, &json!([raster(json!("max"), "in.tif")]));
    // 512 rows of cells, and one more for the edge that lies on a line: two rows of tiles.
    let on_lines = dir.text("lines.las");
    std::fs::write(&on_lines, strip(5_120, 12_800)).unwrap();
    let cases = cases.iter().map(|(name, stages)| (*name, &file, stages));
    let of_lines = json!([raster(json!("max"), "i_*.tif")]);
    let mut wrong = Vec::new();
    for (name, file, stages) in cases.chain([("lines", &on_lines, &of_lines)]) {
        let [most, said] = held(&pool, file, stages);
        println!("{name}: {most} of {said}");
        // Each has the tiles.
        assert!(most > 40 << 20, "{name}: {most}");
        if most > said + BESIDE {
            wrong.push(format!("{name}: {most} of {said}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
