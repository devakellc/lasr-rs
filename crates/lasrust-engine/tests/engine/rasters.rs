//! `load_raster` (EN-33, ST-15), taken by a stage of the tests.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

use lasrust_core::{Cell, PointCloud, RasterView, ValuesMut};
use lasrust_engine::engine::{Ended, Engine, Own, Points, StageChunk};
use lasrust_engine::pipeline::{ConnectKey, Operation};
use lasrust_engine::raster_file::RasterWindow;
use lasrust_engine::reads::{Mode, ReadPlan, ReadSettings};
use lasrust_io::{ByteSources, Environment, HttpSettings};
use serde_json::{Value, json};

use super::made::{Dir, Input, data, no_files, pool, run, tiles};

/// The file whose cells lie 4 m beside multiples of 10 m.
pub(super) const BESIDE: &str = "raster/topo_10m_beside.tif";

pub(super) fn load(file: &str, band: u32) -> Value {
    json!({"algoname": "load_raster", "file": file, "band": band, "uid": "r"})
}

fn take() -> Value {
    json!({"algoname": "transform_with", "connect": "r"})
}

/// A point and the value of its cell.
type Found = ([f64; 2], Option<f32>);

/// Runs a pipeline whose `transform_with` a raster looks each point up, and gives the
/// points with their values and the most bytes of a window.
fn looked_up(input: &Input, threads: usize, budget: u64) -> (Vec<Found>, u64, Ended) {
    let plan = input.plan();
    assert_eq!(plan.mode(), Mode::Loaded);
    let (all, most) = (Mutex::new(Vec::new()), AtomicU64::new(0));
    let look = |chunk: &StageChunk<'_>, cloud: &mut PointCloud| {
        let window: &RasterWindow = chunk.connected(ConnectKey::Connect)?;
        most.fetch_max(size_of_val(window.cells()) as u64, SeqCst);
        let of = |name: &str| {
            let mut values = vec![0.0; cloud.len()];
            let id = cloud.schema().find(name).unwrap();
            cloud.read_f64(id, 0, &mut values).unwrap();
            values
        };
        let points = of("X").into_iter().zip(of("Y"));
        let found = points.map(|(x, y)| {
            let cell = window.grid().cell(x, y);
            // Every cell of the raster that a point is in is in the window.
            assert!(cell.is_none_or(|c| {
                window.rows().contains(&c.row) && window.cols().contains(&c.col)
            }));
            ([x, y], cell.and_then(|cell| window.value(0, cell)))
        });
        all.lock().unwrap().extend(found);
        Ok(())
    };
    let engine = Engine::with(&plan, |setup| {
        let of_raster = setup
            .connection(ConnectKey::Connect)
            .is_some_and(|c| !c.of_run);
        of_raster.then(|| Own::new(Points(look)))
    });
    let (pool, files) = (pool(threads), no_files());
    let ended = run(engine.unwrap(), &pool, &files, |s| s.budget = budget);
    (all.into_inner().unwrap(), most.into_inner(), ended)
}

/// Looks the points up in chunks of their own, also those beside the windows, against
/// the numbers of [`tiled`] over the whole file; gives how many there are, and how many
/// beside a window.
fn looked_up_beside(input: &Input, threads: usize, size: f64, corner: [f64; 2]) -> (u64, u64) {
    let (all, beside) = (AtomicU64::new(0), AtomicU64::new(0));
    let plan = input.plan();
    let look = |chunk: &StageChunk<'_>, cloud: &mut PointCloud| {
        let window = chunk.connected_raster(ConnectKey::Connect)?;
        let of = |name: &str| {
            let mut values = vec![0.0; cloud.len()];
            let id = cloud.schema().find(name).unwrap();
            cloud.read_f64(id, 0, &mut values).unwrap();
            values
        };
        let (x, y) = (of("X"), of("Y"));
        let has = |c: Cell| window.rows().contains(&c.row) && window.cols().contains(&c.col);
        let expected = |x: f64, y: f64| {
            let number = number_at(x, y, size, corner);
            // A NaN is no value.
            (number != 0).then_some(number as f32)
        };
        for (x, y) in x.into_iter().zip(y) {
            let cell = window.cell(x, y).unwrap();
            assert_eq!(window.value(0, cell), expected(x, y), "{x} {y}");
            beside.fetch_add(u64::from(!has(cell)), SeqCst);
            all.fetch_add(1, SeqCst);
            // Those between whose centres it is.
            for [east, south] in [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]] {
                let half = size / 2.0;
                let cell = window.cell(x + east * half, y + south * half).unwrap();
                let [x, y] = window.centre(cell);
                assert_eq!(window.value(0, cell), expected(x, y), "{x} {y}");
            }
        }
        Ok(())
    };
    // A `filter` stands for a stage that changes the heights, here by 200 m.
    let raise = |_: &StageChunk<'_>, cloud: &mut PointCloud| {
        // In steps of 0.01 m.
        let ValuesMut::I32(heights) = cloud.values_mut(2) else {
            panic!("Z is an i32");
        };
        heights.iter_mut().for_each(|z| *z += 20_000);
        Ok(())
    };
    let engine = Engine::with(&plan, |setup| {
        let of_raster = setup
            .connection(ConnectKey::Connect)
            .is_some_and(|c| !c.of_run);
        match setup.stage().operation() {
            Operation::DeletePoints => Some(Own::new(Points(raise))),
            _ => of_raster.then(|| Own::new(Points(look))),
        }
    });
    let (pool, files) = (pool(threads), no_files());
    let ended = run(engine.unwrap(), &pool, &files, |s| s.budget = 64 << 20);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    (all.into_inner(), beside.into_inner())
}

/// What `tools/fixtures/rasters.py` writes in a cell.
fn height(band: u32, row: u32, col: u32) -> f32 {
    790.0 + 100.0 * band as f32 + ((row * 7 + col * 3) % 101) as f32 * 0.25
}

/// V298: each point has the cell of the file that holds it, in chunks and without, and a
/// chunk reads the cells that it needs alone.
#[test]
fn each_point_has_its_cell_in_every_chunk() {
    let points = [data("heights/topography.laz")];
    for (chunk, buffer, most) in [(0, 0, 32 * 32), (60, 0, 11 * 11), (60, 15, 12 * 12)] {
        let options = json!({"chunk": chunk, "buffer": buffer});
        let stages = json!([
            {"algoname": "add_attribute", "name": "cell", "data_type": "double",
             "description": ""},
            load(&data(BESIDE), 2),
            take(),
        ]);
        let input = Input::new(&points, &options, &stages);
        // The stage asks for a cell more on each side (ST-10).
        let expected = f64::from(buffer).max(10.0);
        assert_eq!(input.plan().chunks().buffer().width(), expected);
        let (found, bytes, ended) = looked_up(&input, 3, 1 << 32);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        assert!(bytes <= 4 * most, "{chunk}: {bytes}");
        assert!(found.len() >= 46_779);
        for ([x, y], value) in found {
            let (col, row) = ((x - 273_344.0) / 10.0, (5_274_664.0 - y) / 10.0);
            let is_in = |at: f64| (0.0..32.0).contains(&at);
            let expected = (is_in(col) && is_in(row)).then(|| height(2, row as u32, col as u32));
            assert_eq!(value, expected, "{x} {y}");
        }
    }
}

/// The tiles of 256 by 256 cells that a file of [`tiff`] has, however many lie in the
/// raster: so many that those side by side, and near each other, differ.
const KINDS: u32 = 7;

/// Which of these the tile at a place of the raster is.
fn kind(row: u32, col: u32) -> u32 {
    (3 * row + col) % KINDS
}

/// The cells of the tiles of [`tiled`]: the value of a cell is its number, which goes on
/// from one kind of tile to the next, but for the first, a NaN.
fn numbered(tiles: u32) -> Vec<Vec<u8>> {
    let value = |at: u32| if at == 0 { f32::NAN } else { at as f32 };
    let of = |kind: u32| {
        let numbers = kind * 256 * 256..(kind + 1) * 256 * 256;
        numbers.flat_map(|at| value(at).to_le_bytes()).collect()
    };
    (0..KINDS.min(tiles * tiles)).map(of).collect()
}

/// A TIFF of tiles of 256 by 256 cells of `f32` with the values of [`numbered`].
pub(super) fn tiled(tiles: u32, size: f64, corner: [f64; 2]) -> Vec<u8> {
    tiff(tiles, [size; 2], corner, 1, &numbered(tiles))
}

/// The number that the cell of a place has in [`tiled`].
fn number_at(x: f64, y: f64, size: f64, [west, north]: [f64; 2]) -> u32 {
    let near = |place: f64| {
        let line = place.round();
        if (place - line).abs() < 1e-6 {
            line
        } else {
            place.floor()
        }
    };
    let (col, row) = (near((x - west) / size), near((north - y) / size));
    let (col, row) = (col as u32, row as u32);
    (kind(row / 256, col / 256) * 256 + row % 256) * 256 + col % 256
}

/// The same, in the format of Deflate, though not smaller.
fn deflated(tiles: u32, size: f64, corner: [f64; 2]) -> Vec<u8> {
    let packed: Vec<_> = (numbered(tiles).iter())
        .map(|cells| in_deflate(cells))
        .collect();
    tiff(tiles, [size; 2], corner, 8, &packed)
}

/// These bytes in the format of Deflate, as they are.
fn in_deflate(cells: &[u8]) -> Vec<u8> {
    let mut packed = vec![0x78, 0x01];
    let pieces = cells.chunks(0xffff).collect::<Vec<_>>();
    for (at, piece) in pieces.iter().enumerate() {
        let length = piece.len() as u16;
        packed.push(u8::from(at + 1 == pieces.len()));
        packed.extend([length, !length].map(u16::to_le_bytes).as_flattened());
        packed.extend(*piece);
    }
    let (mut a, mut b) = (1_u32, 0_u32);
    for byte in cells {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    packed.extend((b << 16 | a).to_be_bytes());
    packed
}

/// A TIFF with the bytes of these tiles, of one length, packed like this: each of the
/// raster has those of its [`kind`], or of the only one.
pub(super) fn tiff(
    tiles: u32,
    [width, height]: [f64; 2],
    [west, north]: [f64; 2],
    codec: u32,
    kinds: &[Vec<u8>],
) -> Vec<u8> {
    const TILE: u32 = 256;
    let count = tiles * tiles;
    let bytes = kinds[0].len() as u32;
    let values_at = 8 + 2 + 12 * 13 + 4;
    let doubles: Vec<f64> = vec![width, height, 0.0, 0.0, 0.0, 0.0, west, north, 0.0];
    let offsets_at = values_at + 8 * doubles.len() as u32;
    let counts_at = offsets_at + 4 * count;
    let tile_at = counts_at + 4 * count;
    // The number of a single tile is in the tag itself.
    let one_or_all = |value: u32, place: u32| if count == 1 { value } else { place };
    let (short, long, double) = (3_u16, 4_u16, 12_u16);
    let tags = [
        (256_u16, long, 1, tiles * TILE),
        (257, long, 1, tiles * TILE),
        (258, short, 1, 32),
        (259, short, 1, codec),
        (262, short, 1, 1),
        (277, short, 1, 1),
        (322, long, 1, TILE),
        (323, long, 1, TILE),
        (324, long, count, one_or_all(tile_at, offsets_at)),
        (325, long, count, one_or_all(bytes, counts_at)),
        (339, short, 1, 3),
        (33550, double, 3, values_at),
        (33922, double, 6, values_at + 24),
    ];
    let mut file = b"II\x2a\0\x08\0\0\0".to_vec();
    file.extend((tags.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in tags {
        file.extend(tag.to_le_bytes());
        file.extend(kind.to_le_bytes());
        file.extend([count, value].map(u32::to_le_bytes).as_flattened());
    }
    file.extend([0; 4]);
    doubles.iter().for_each(|v| file.extend(v.to_le_bytes()));
    let places = (0..count).map(|at| {
        let kind = kind(at / tiles, at % tiles) as usize % kinds.len();
        tile_at + kind as u32 * bytes
    });
    let counts = (0..count).map(|_| bytes);
    let all: Vec<u32> = places.chain(counts).collect();
    all.iter().for_each(|v| file.extend(v.to_le_bytes()));
    kinds.iter().for_each(|tile| file.extend(tile));
    file
}

/// A raster of 1.6 GB in a run of 24 MB: each chunk has its window alone.
#[test]
fn a_raster_larger_than_the_memory_is_read_by_window() {
    let folder = Dir::new();
    let path = folder.text("large.tif");
    // Over the two tiles of points, 200 by 100 m, and far around them.
    let [west, north] = [600.0, 2500.0];
    std::fs::write(&path, tiled(80, 0.05, [west, north])).unwrap();
    let stages = json!([load(&path, 1), {"algoname": "transform_with", "connect": "r"}]);
    let input = Input::new(&tiles(), &json!({"chunk": 25}), &stages);
    let plan = input.plan();
    let budget = 24 << 20;
    let whole = u64::from(plan.raster(1).unwrap().grid().ncols()).pow(2) * 4;
    assert!(whole > 60 * budget);
    // 25 m, and a cell on both sides for the stage and one for the window.
    let of_window = 506_u64.pow(2) * 4;
    for chunk in plan.chunks().iter().filter(|chunk| plan.reads(chunk)) {
        let memory = plan.units(&chunk).unwrap().estimate.memory;
        // Beside the cells their marks, 1.5 bytes for each.
        assert!(
            memory > 500 * 500 * 4 && memory < of_window / 8 * 11 + (4 << 20),
            "{memory}"
        );
    }
    // Another window is there beside the first; what is read of a file is there once.
    let taken = json!({"algoname": "transform_with", "connect": "r"});
    let mut again = load(&path, 1);
    again["uid"] = "s".into();
    let stages =
        json!([load(&path, 1), again, taken, {"algoname": "transform_with", "connect": "s"}]);
    let twice = Input::new(&tiles(), &json!({"chunk": 25}), &stages);
    let twice = twice.plan();
    let memory = |plan: &ReadPlan<'_>| -> Vec<u64> {
        let chunks = plan.chunks().iter().filter(|chunk| plan.reads(chunk));
        let of = |chunk| plan.units(&chunk).unwrap().estimate.memory;
        chunks.map(of).collect()
    };
    // Some chunks at the edge are narrow.
    let both = memory(&twice).into_iter().zip(memory(&plan));
    let more = both.map(|(twice, once)| twice - once).max().unwrap();
    // The needs of two stages that change points add up (EN-15): both windows have a cell
    // more on each side than the one had.
    // The second stage has marks of its own.
    let of_two = 2 * 508_u64.pow(2) * 11 / 2 - 506_u64.pow(2) * 11 / 2;
    assert!(more > 500 * 500 * 4 && more <= of_two, "{more}");
    let (found, bytes, ended) = looked_up(&input, 4, budget);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    assert!(bytes > 500 * 500 * 4 && bytes <= of_window, "{bytes}");
    assert!(found.len() > 100);
    for ([x, y], value) in found {
        let number = number_at(x, y, 0.05, [west, north]);
        // A NaN is no value.
        assert_eq!(value, (number != 0).then_some(number as f32), "{x} {y}");
    }
}

/// EN-23: chunks side by side share the tiles that are unpacked, whose bytes are taken
/// off the budget; one chunk reads each once, and nothing is unpacked in a plain file.
#[test]
fn the_tiles_of_a_packed_raster_are_kept_for_the_next_chunk() {
    let folder = Dir::new();
    let corner = [600.0, 2500.0];
    let paths = ["plain.tif", "packed.tif"].map(|name| folder.text(name));
    std::fs::write(&paths[0], tiled(80, 0.05, corner)).unwrap();
    std::fs::write(&paths[1], deflated(80, 0.05, corner)).unwrap();
    let input = |path: &str, chunk: u32| {
        let taken = json!({"algoname": "transform_with", "connect": "r"});
        let stages = json!([load(path, 1), taken]);
        Input::new(&tiles(), &json!({"chunk": chunk}), &stages)
    };
    let store = |input: &Input| input.plan().raster(1).unwrap().store_memory();
    let [plain, packed] = [&paths[0], &paths[1]].map(|path| input(path, 25));
    assert_eq!(store(&plain), 0);
    // Two rows of chunks: 3 or 4 tiles down each, and some 17 across.
    let tile = 256 * 256 * 4;
    let bytes = store(&packed);
    assert!(
        bytes > 2 * 3 * 16 * tile && bytes < 2 * 4 * 19 * tile,
        "{bytes}"
    );
    let one = Input::new(
        &tiles()[..1],
        &json!({}),
        &json!([load(&paths[1], 1), {"algoname": "transform_with", "connect": "r"}]),
    );
    assert_eq!(store(&one), 0);

    let budget = bytes + (8 << 20);
    let sorted = |input: &Input| {
        let (mut found, _, ended) = looked_up(input, 4, budget);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        found.sort_by(|(a, _), (b, _)| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
        (found, ended.report.to_json())
    };
    let ((of_plain, plain), (of_packed, packed)) = (sorted(&plain), sorted(&packed));
    let other = of_plain.iter().zip(&of_packed).find(|(a, b)| a != b);
    assert!(
        of_plain.len() > 100 && of_plain.len() == of_packed.len() && other.is_none(),
        "{} points and {}: {other:?}\n{plain}\n{packed}",
        of_plain.len(),
        of_packed.len()
    );
    // With what waits taken off too, no chunk has room beside the tiles.
    let alone = |report: &str| report.contains("each ran alone");
    assert!(
        !alone(&plain) && alone(&packed),
        "{bytes} bytes of tiles\n{plain}\n{packed}"
    );
}

/// EN-23: all files of a run keep an eighth of the budget at most.
#[test]
fn what_is_kept_of_packed_rasters_has_a_limit() {
    let folder = Dir::new();
    let path = folder.text("packed.tif");
    std::fs::write(&path, deflated(80, 0.05, [600.0, 2500.0])).unwrap();
    let take = |uid: &str| json!({"algoname": "transform_with", "connect": uid});
    let mut again = load(&path, 1);
    again["uid"] = "s".into();
    let stages = json!([load(&path, 1), again, take("r"), take("s")]);
    let input = Input::new(&tiles(), &json!({"chunk": 25}), &stages);
    for budget in [16 << 20, 64 << 20] {
        let mut http = HttpSettings::default();
        http.scheduler = http.scheduler.with_budget(budget);
        let sources = ByteSources::new(http, Environment::default());
        let settings = ReadSettings::default();
        let plan = ReadPlan::new(&input.pipeline, &input.catalog, &sources, settings, &[]).unwrap();
        let [a, b] = [1, 2].map(|stage| plan.raster(stage).unwrap().store_memory());
        assert_eq!((a, b), (budget / 16, budget / 16));
    }
}

/// EN-23: what the I/O layer takes is taken off when only a raster is remote.
#[test]
#[cfg(feature = "remote")]
fn a_remote_raster_takes_what_remote_points_take() {
    let folder = Dir::new();
    let server = super::server::Server::start();
    let (path, file) = (folder.text("local.tif"), tiled(1, 10.0, [500.0, 3000.0]));
    std::fs::write(&path, &file).unwrap();
    server.put("/remote.tif", file);
    let alone = |path: &str| {
        let taken = json!({"algoname": "transform_with", "connect": "r"});
        let input = Input::new(&tiles(), &json!({}), &json!([load(path, 1), taken]));
        // Enough for a chunk, and less than the 1 GiB of the settings of the tests.
        let (found, _, ended) = looked_up(&input, 1, 512 << 20);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        (
            found.iter().filter(|(_, value)| value.is_some()).count(),
            ended.report.to_json().contains("each ran alone"),
        )
    };
    let (local, remote) = (alone(&path), alone(&server.url("/remote.tif")));
    assert!(local.0 > 0 && local.0 == remote.0);
    assert_eq!((local.1, remote.1), (false, true));
}

/// The plan of these stages over the tiles, or why there is none, and its warnings.
pub(super) fn planned(files: &[String], stages: Value) -> Result<Vec<String>, String> {
    let input = Input::new(files, &json!({}), &stages);
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(
        &input.pipeline,
        &input.catalog,
        &input.sources,
        settings,
        &[],
    );
    let told = |plan: ReadPlan<'_>| plan.warnings().iter().map(ToString::to_string).collect();
    plan.map(told).map_err(|error| error.to_string())
}

/// The west and the north edge of the tiles.
fn tiles_corner() -> [f64; 2] {
    let input = Input::new(&tiles(), &json!({}), &json!([{"algoname": "nothing"}]));
    let boxes = input.catalog.sources().iter().map(|source| source.bounds());
    boxes.fold([f64::INFINITY, f64::NEG_INFINITY], |[x, y], b| {
        [x.min(b.xmin()), y.max(b.ymax())]
    })
}

/// EN-10: what is wrong with a file is found before anything is read.
#[test]
fn a_file_that_cannot_be_used_is_refused() {
    let folder = Dir::new();
    let text = folder.text("text.tif");
    std::fs::write(&text, "no raster").unwrap();
    let missing = folder.text("missing.tif");
    let points = [data("heights/topography.laz")];
    for (files, file, band, expected) in [
        (&tiles()[..], data(BESIDE), 1, "the points do not meet"),
        (
            &points,
            data(BESIDE),
            3,
            "it has 2 bands, and band 3 is asked for",
        ),
        (&points, text, 1, "text.tif"),
        (&points, missing, 1, "missing.tif"),
    ] {
        // Whether or not a stage takes it.
        for more in [vec![], vec![take()]] {
            let mut stages = vec![load(&file, band)];
            stages.extend(more);
            stages.push(json!({"algoname": "summarise"}));
            let error = planned(files, stages.into()).unwrap_err();
            assert!(error.starts_with("stage 3, 'load_raster': "), "{error}");
            assert!(error.contains(expected), "{error}");
        }
    }
    // A chunk that is stopped before asks for nothing.
    let stop = json!({"algoname": "stop_if", "condition": "outside_bbox",
        "xmin": 0.0, "ymin": 0.0, "xmax": 1.0, "ymax": 1.0});
    assert_eq!(
        planned(&tiles(), json!([stop, load(&data(BESIDE), 1)])),
        Ok(vec![])
    );
}

/// The rasters of a run have one grid (DM-26): a file on none is an error where a stage
/// makes a raster of it, and only there (ST-15).
#[test]
fn a_filter_takes_only_cells_on_a_grid_of_the_run() {
    let folder = Dir::new();
    let of = |name: &str, sides: [f64; 2], corner: [f64; 2]| {
        let (name, cells) = (folder.text(name), vec![0; 256 * 256 * 4]);
        std::fs::write(&name, tiff(4, sides, corner, 1, &[cells])).unwrap();
        name
    };
    // Around the tiles, with cells of 2 m.
    let [x, y] = tiles_corner().map(|v| 2.0 * (v / 2.0).round());
    let on = of("on.tif", [2.0, 2.0], [x, y]);
    let shifted = of("shifted.tif", [2.0, 2.0], [x + 0.5, y]);
    let long = of("long.tif", [2.0, 1.0], [x, y]);
    for (file, reason) in [
        (&on, None),
        (&shifted, Some("do not lie on multiples of their size")),
        (&long, Some("are not square")),
    ] {
        assert_eq!(
            planned(&tiles(), json!([load(file, 1), take()])),
            Ok(vec![])
        );
        for (name, size) in [("focal", json!(6)), ("pit_fill", Value::Null)] {
            let mut stage = json!({"algoname": name, "connect": "r"});
            if !size.is_null() {
                stage["size"] = size;
            }
            let found = planned(&tiles(), json!([load(file, 1), stage]));
            let expected = reason.map_or(Ok(vec![]), |reason| {
                Err(format!(
                    "stage 4, '{name}' makes a raster out of {file}, whose cells {reason}: the \
                     rasters of a run have one grid"
                ))
            });
            assert_eq!(found, expected);
        }
    }
}

/// ST-15: nothing is converted, and a CRS that is known to be another is told once, that
/// of the points being the one where the raster is taken.
#[test]
fn a_raster_of_another_crs_is_told() {
    let points = [data("heights/topography.laz")];
    let of = |stages: Vec<Value>| planned(&points, stages.into()).unwrap();
    let raster = || load(&data(BESIDE), 1);
    let set = json!({"algoname": "set_crs", "epsg": 26917});
    assert_eq!(of(vec![raster(), take(), take()]), Vec::<String>::new());
    let told = of(vec![raster(), set, take(), take()]);
    let [warning] = &told[..] else {
        panic!("{told:?}")
    };
    assert!(
        warning.starts_with("stage 3, 'load_raster': the CRS of "),
        "{warning}"
    );
    assert!(
        warning.contains("is EPSG:2949, and that of the points EPSG:26917"),
        "{warning}"
    );
}

/// What the reader has to say of a file is told once, though two stages read it.
#[test]
fn what_is_told_of_a_raster_is_told_once() {
    let folder = Dir::new();
    let path = folder.text("large.tif");
    std::fs::write(&path, tiled(1, 10.0, [500.0, 3000.0])).unwrap();
    let beside = "<PAMDataset><SRS>no CRS</SRS></PAMDataset>";
    std::fs::write(format!("{path}.aux.xml"), beside).unwrap();
    let mut again = load(&path, 1);
    again["uid"] = "s".into();
    let told = planned(&tiles(), json!([load(&path, 1), again])).unwrap();
    assert!(told.len() == 1 && told[0].contains("large.tif"), "{told:?}");
}

/// ST-14, D310: a raster file is that of the points where they are taken to, whether it
/// is loaded before or after a matrix moves them.
#[test]
fn a_raster_file_and_a_matrix() {
    let points = [data("heights/topography.laz")];
    // A quarter turn about the middle of the raster, and 20 m to the east.
    let [x, y] = [273_504.0, 5_274_504.0];
    let turn = [
        0.,
        -1.,
        0.,
        x + y + 20.0,
        1.,
        0.,
        0.,
        y - x,
        0.,
        0.,
        1.,
        0.,
        0.,
        0.,
        0.,
        1.,
    ];
    let matrix = json!({"algoname": "load_matrix", "matrix": turn, "uid": "m"});
    let moves = json!({"algoname": "transform_with", "connect": "m"});
    let raster = load(&data(BESIDE), 1);
    let take = json!({"algoname": "transform_with", "connect": "r"});
    let query = |stages: Vec<Value>| {
        // A part of the raster at its south edge, which goes to its east.
        let mut all = vec![
            json!({"algoname": "build_catalog", "files": points}),
            json!({"algoname": "reader", "xmin": [273_450], "ymin": [5_274_360],
                   "xmax": [273_490], "ymax": [5_274_400]}),
        ];
        all.extend(stages);
        Input::of(json!({ "pipeline": all }).to_string().as_bytes())
    };
    for stages in [
        vec![raster.clone(), matrix.clone(), moves.clone(), take.clone()],
        vec![matrix, moves, raster, take],
    ] {
        let (found, bytes, ended) = looked_up(&query(stages), 2, 1 << 32);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        // 40 m and 10 on both sides, and a cell more: not the whole raster.
        assert!(bytes <= 4 * 9 * 9, "{bytes}");
        let mut some = 0;
        for ([x, y], value) in found {
            assert!(x > 273_600.0, "{x}");
            let (col, row) = ((x - 273_344.0) / 10.0, (5_274_664.0 - y) / 10.0);
            let expected = (col < 32.0).then(|| height(1, row as u32, col as u32));
            assert_eq!(value, expected, "{x} {y}");
            some += usize::from(value.is_some());
        }
        assert!(some > 50, "{some}");
    }
}

/// EN-35: the run does not write over a raster that it reads.
#[test]
fn a_raster_that_is_read_is_no_output() {
    let folder = Dir::new();
    let path = folder.text("large.tif");
    std::fs::write(&path, tiled(1, 10.0, [500.0, 3000.0])).unwrap();
    let written = json!({"algoname": "rasterize", "res": 5, "method": "max", "output": path});
    let error = planned(&tiles(), json!([load(&path, 1), written])).unwrap_err();
    assert!(error.contains("large.tif"), "{error}");
    assert!(planned(&tiles(), json!([load(&path, 1)])).is_ok());
}

/// A tile that cannot be read fails the chunks that need it, and the message names the
/// file.
#[test]
fn a_damaged_raster_fails_the_chunk() {
    let folder = Dir::new();
    let path = folder.text("short.tif");
    let mut file = tiled(1, 10.0, [500.0, 3000.0]);
    file.truncate(file.len() - 250_000);
    std::fs::write(&path, file).unwrap();
    let stages = json!([load(&path, 1), {"algoname": "transform_with", "connect": "r"}]);
    let input = Input::new(&tiles(), &json!({}), &stages);
    let (_, _, ended) = looked_up(&input, 1, 1 << 32);
    let message = ended.message.unwrap();
    assert!(message.contains("short.tif"), "{message}");
    assert!(message.contains("within a strip or tile"), "{message}");
}

/// The product is looked at cell by cell too.
#[test]
fn a_cell_beyond_the_window_has_no_value() {
    let points = [data("heights/topography.laz")];
    let taken = json!({"algoname": "transform_with", "connect": "r"});
    // It gets the whole chunk, when all is known that its points take.
    let whole = json!({"algoname": "nothing", "loop": true});
    let stages = json!([whole, load(&data(BESIDE), 1), taken]);
    let input = Input::new(&points, &json!({"chunk": 60}), &stages);
    let plan = input.plan();
    let counted = Mutex::new(BTreeMap::new());
    let count = |chunk: &StageChunk<'_>, _: &mut PointCloud| {
        let counts = chunk.runner().counted();
        counted.lock().unwrap().insert(chunk.plan().place(), counts);
        Ok(())
    };
    let look = |chunk: &StageChunk<'_>, _: &mut PointCloud| {
        // The estimate knew of the window: the chunk counts with no more than before.
        let before = counted.lock().unwrap()[&chunk.plan().place()];
        assert_eq!(chunk.runner().counted(), before);
        let window = chunk.connected_raster(ConnectKey::Connect)?;
        let (rows, cols) = (window.rows(), window.cols());
        assert!(rows.len() < 32 || cols.len() < 32);
        for row in 0..33 {
            for col in 0..33 {
                let is_in = rows.contains(&row) && cols.contains(&col);
                let expected = is_in.then(|| height(1, row, col));
                assert_eq!(window.value(0, Cell { row, col }), expected);
            }
        }
        Ok(())
    };
    let engine = Engine::with(&plan, |setup| match setup.stage().operation() {
        _ if setup.index() == 1 => Some(Own::new(Points(count))),
        Operation::TransformWith { .. } => Some(Own::new(Points(look))),
        _ => None,
    });
    let (pool, files) = (pool(2), no_files());
    let ended = run(engine.unwrap(), &pool, &files, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
}

/// D346: a header that declares too small a box (DM-24) makes the window too small, and
/// each point has its own cell all the same.
#[test]
fn points_beside_the_declared_box_have_their_cells() {
    let folder = Dir::new();
    let corner = [900.0, 2150.0];
    let paths = ["plain.tif", "packed.tif"].map(|name| folder.text(name));
    std::fs::write(&paths[0], tiled(20, 0.1, corner)).unwrap();
    std::fs::write(&paths[1], deflated(20, 0.1, corner)).unwrap();
    let mut count = 0;
    let files: Vec<String> = tiles()
        .iter()
        .enumerate()
        .map(|(at, tile)| {
            let mut bytes = std::fs::read(tile).unwrap();
            let number =
                |bytes: &[u8], at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
            // The highest X and Y of the header, which lose three quarters of the box.
            for at in [179, 195] {
                let (high, low) = (number(&bytes, at), number(&bytes, at + 8));
                let high = low + (high - low) / 4.0;
                bytes[at..at + 8].copy_from_slice(&high.to_le_bytes());
            }
            count += u64::from(u32::from_le_bytes(bytes[107..111].try_into().unwrap()));
            let path = folder.text(&format!("{at}.las"));
            std::fs::write(&path, bytes).unwrap();
            path
        })
        .collect();
    for (path, threads) in paths.iter().zip([1, 4]).chain(paths.iter().zip([4, 1])) {
        let taken = json!({"algoname": "transform_with", "connect": "r"});
        let input = Input::new(&files, &json!({}), &json!([load(path, 1), taken]));
        let (all, beside) = looked_up_beside(&input, threads, 0.1, corner);
        assert_eq!(all, count);
        assert!(beside > all / 2, "{beside} of {all}");
    }
}

/// D346: the window behind a matrix that tilts goes by the heights that the headers
/// declare, and a stage can change them before.
#[test]
fn points_with_other_heights_have_their_cells_behind_a_matrix() {
    let folder = Dir::new();
    let path = folder.text("large.tif");
    let corner = [1100.0, 2150.0];
    std::fs::write(&path, tiled(20, 0.1, corner)).unwrap();
    // The height goes to X.
    let tilt = [
        1., 0., 1., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    let stages = json!([
        {"algoname": "filter"},
        {"algoname": "load_matrix", "matrix": tilt, "check": false, "uid": "m"},
        {"algoname": "transform_with", "connect": "m"},
        load(&path, 1),
        {"algoname": "transform_with", "connect": "r"},
    ]);
    let input = Input::new(&tiles()[..1], &json!({}), &stages);
    for threads in [1, 4] {
        let (all, beside) = looked_up_beside(&input, threads, 0.1, corner);
        assert!(all > 100 && beside > all / 2, "{beside} of {all}");
    }
}

/// The window has the cells of every stage that takes the raster, also of one behind a
/// matrix.
#[test]
fn the_window_is_that_of_all_that_take_the_raster() {
    let points = [data("heights/topography.laz")];
    let north = [
        1., 0., 0., 0., 0., 1., 0., 100., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    let query = json!({ "pipeline": [
        {"algoname": "build_catalog", "files": points},
        {"algoname": "reader", "xmin": [273_450], "ymin": [5_274_400],
         "xmax": [273_490], "ymax": [5_274_440]},
        {"algoname": "load_matrix", "matrix": north, "uid": "m"},
        load(&data(BESIDE), 1),
        {"algoname": "transform_with", "connect": "r"},
        {"algoname": "transform_with", "connect": "m"},
        {"algoname": "transform_with", "connect": "r"},
    ]});
    // Both assert that their cells are in the window.
    let input = Input::of(query.to_string().as_bytes());
    let (found, _, ended) = looked_up(&input, 1, 1 << 32);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let half = |is_moved: bool| {
        found
            .iter()
            .filter(move |([_, y], _)| (*y > 5_274_470.0) == is_moved)
    };
    assert!(half(false).count() > 50 && half(false).count() == half(true).count());
}

/// ST-10: the buffer of a run is a cell of the raster, the longer side of one that is
/// not square.
#[test]
fn the_buffer_is_the_longer_side_of_a_cell() {
    let folder = Dir::new();
    let path = folder.text("oblong.tif");
    let cells = [vec![0; 256 * 256 * 4]];
    for sides in [[2.0, 7.0], [7.0, 2.0]] {
        std::fs::write(&path, tiff(1, sides, [900.0, 2300.0], 1, &cells)).unwrap();
        let taken = json!({"algoname": "transform_with", "connect": "r"});
        let input = Input::new(
            &tiles(),
            &json!({"chunk": 25}),
            &json!([load(&path, 1), taken]),
        );
        assert_eq!(input.plan().chunks().buffer().width(), 7.0);
    }
}

/// D350: what a row of chunks needs is kept beyond 256 MiB, up to an eighth of the
/// budget, and where that has no room the plan says which budget would do.
#[test]
fn a_row_of_chunks_has_its_tiles_kept_or_the_plan_warns() {
    let folder = Dir::new();
    let path = folder.text("packed.tif");
    // 200 m are 16,000 columns, and 25 m 2,000 rows: some 9 by 64 tiles of 256 KiB.
    std::fs::write(&path, deflated(80, 0.0125, [990.0, 2110.0])).unwrap();
    let taken = json!({"algoname": "transform_with", "connect": "r"});
    let stages = json!([load(&path, 1), taken]);
    let planned = |chunk: u32, budget: u64, threads: usize| {
        let input = Input::new(&tiles(), &json!({"chunk": chunk}), &stages);
        let mut http = HttpSettings::default();
        http.scheduler = http.scheduler.with_budget(budget);
        let sources = ByteSources::new(http, Environment::default());
        let settings = ReadSettings {
            threads: NonZeroUsize::new(threads),
            ..ReadSettings::default()
        };
        let plan = ReadPlan::new(&input.pipeline, &input.catalog, &sources, settings, &[]).unwrap();
        let told: Vec<_> = plan.warnings().iter().map(ToString::to_string).collect();
        (plan.raster(1).unwrap().store_memory(), told)
    };
    let of = |chunk, budget| planned(chunk, budget, 0);
    let mib = 1 << 20;
    let (large, told) = of(50, 64 << 30);
    assert_eq!(told, Vec::<String>::new());
    assert!(large > 256 * mib && large < 400 * mib, "{large}");
    // With just that budget it has room, and with a MiB less it has none.
    let enough = (large * 8).div_ceil(mib) * mib;
    assert_eq!(of(50, enough), (large, vec![]));
    let (kept, told) = of(50, enough - mib);
    assert!(kept < large && kept <= (enough - mib) / 8, "{kept}");
    let [told] = &told[..] else {
        panic!("{told:?}")
    };
    assert!(told.starts_with("stage 3, 'load_raster': "), "{told}");
    assert!(told.contains("packed.tif"), "{told}");
    assert!(
        told.ends_with(&format!("`--memory {}M` has room", enough / mib)),
        "{told}"
    );
    // Two chunks at once for each thread: 8 are both rows of chunks.
    let (more, told) = planned(50, 64 << 30, 4);
    assert!(
        more > large + large / 4 && told.is_empty(),
        "{more} {told:?}"
    );
    assert_eq!(planned(50, enough, 4).1.len(), 1);
    // By file, two chunks share the tiles at their common edge alone: hardly any is
    // unpacked again, whatever is kept.
    let (kept, told) = of(0, 1 << 30);
    assert!(kept > 0 && told.is_empty(), "{kept} {told:?}");
    assert_eq!(of(0, 16 * mib).1, Vec::<String>::new());
    // Of tiles of 128 m both files need most.
    std::fs::write(&path, deflated(2, 0.5, [990.0, 2110.0])).unwrap();
    let (kept, told) = of(0, 16 * mib);
    assert!(kept > 0 && told.is_empty(), "{kept} {told:?}");
    let (_, told) = of(0, 4 * mib);
    assert_eq!(told.len(), 1, "{told:?}");
}
