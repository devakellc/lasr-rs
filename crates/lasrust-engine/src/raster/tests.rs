use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use lasrust_core::{BoundingBox, Cell, Grid, NODATA, ReadTiles, TILE_CELLS, TILE_SIZE, Tile};

use super::*;
use crate::output::{Claims, OutputFiles, OutputName, ScratchFile};
use crate::pipeline::Query;
use crate::plan::{Buffer, Chunks, Cutting, Source};
use crate::runner::seed;

/// An empty directory, removed with its value.
struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let name = format!("lasrust-{name}-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Chunks by file of these boxes.
pub(super) fn chunks(boxes: &[[f64; 4]]) -> Chunks {
    let of = |&[xmin, ymin, xmax, ymax]: &[f64; 4]| Source {
        stem: "f".into(),
        bounds: BoundingBox::new(xmin, ymin, xmax, ymax).unwrap(),
    };
    Chunks::new(boxes.iter().map(of).collect(), &Cutting::default()).unwrap()
}

/// The cells of every chunk at a resolution of 1.
fn cells(chunks: &Chunks) -> (Grid, Vec<ChunkCells>) {
    let merged = MergedCells::new(chunks, 1.0, 1.0, false).unwrap();
    let cells = chunks.iter().map(|chunk| merged.of(&chunk).unwrap());
    (*merged.grid(), cells.collect())
}

fn scratch(directory: &Directory) -> ScratchFile {
    let output = directory.0.join("a.tif");
    let output = OutputName::new("test", output.to_str().unwrap()).unwrap();
    let output = Claims::new([]).unwrap().claim(&output, None).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    files.scratch(&output).unwrap()
}

const RULES: [(&str, Merge); 4] = [
    ("max", Merge::Max),
    ("min", Merge::Min),
    ("count", Merge::Count),
    ("z_mean", Merge::First),
];

/// The value of a cell by the rules, from what each chunk gives, in the order
/// of the chunks.
fn expected(rule: Merge, given: &[f32]) -> f32 {
    let mut values = given.iter().copied().filter(|&v| v != NODATA);
    match rule {
        Merge::Max => values.reduce(f32::max),
        Merge::Min => values.reduce(f32::min),
        Merge::Count => (!given.is_empty()).then_some(given.len() as f32),
        Merge::First => values.next(),
    }
    .unwrap_or(NODATA)
}

/// Chunks that overlap over the corner of four tiles, each value known: any
/// order, 1, 2 and 8 threads, in memory and with the least memory.
#[test]
fn any_order_gives_the_raster_of_the_rules() {
    in_any_order(false);
}

/// The same for queries with a buffer, where each cell is that of the first query with a
/// value for it.
#[test]
fn any_order_gives_the_cells_of_the_first_query() {
    in_any_order(true);
}

/// D428: a default gives way to the value of any other chunk, whatever their order and rank,
/// of files that are run alone and of queries, in memory and with the least of it.
#[test]
fn any_order_puts_a_value_before_a_default() {
    let boxes = [[0.5, 0.5, 599.5, 59.5], [2.5, 2.5, 600.0, 59.5], [0.5; 4]];
    let queries =
        boxes.map(|b| Query::Rectangle(BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap()));
    let all = Source {
        stem: "f".into(),
        bounds: BoundingBox::new(0.0, 0.0, 700.0, 100.0).unwrap(),
    };
    let cutting = Cutting {
        queries: &queries,
        buffer: Buffer::new(1.0, []).unwrap(),
        ..Cutting::default()
    };
    let by_query = Chunks::new(vec![all], &cutting).unwrap();
    let directory = Directory::new("raster-default");
    for (chunks, independent) in [(chunks(&boxes), true), (by_query, false)] {
        let merged = MergedCells::new(&chunks, 1.0, 1.0, independent).unwrap();
        let grid = *merged.grid();
        let cells: Vec<_> = chunks.iter().map(|c| merged.of(&c).unwrap()).collect();
        // Nothing, the default, a value, and a value that is the same number.
        let given = |chunk: usize, cell: Cell| match seed(
            5,
            chunk as u64,
            cell.row.into(),
            cell.col.into(),
        ) % 4
        {
            0 => None,
            1 => Some((-5.0, true)),
            2 => Some((chunk as f32, false)),
            _ => Some((-5.0, false)),
        };
        let layout = || Layout::new(grid, [("a", Merge::First), ("b", Merge::First)]).unwrap();
        for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
            for is_spilt in [false, true] {
                let store = match is_spilt {
                    false => Store::in_memory(layout()),
                    true => Store::with_scratch(layout(), 0, scratch(&directory)),
                };
                for chunk in order {
                    let cells = &cells[chunk];
                    let mut patch = Patch::of_block(&layout(), cells.block().clone());
                    for cell in cells.block().cells() {
                        let slot = patch.slot(cell).unwrap();
                        if let Some((value, is_default)) = given(chunk, cell) {
                            patch.add(0, slot, value);
                            patch.add(1, slot, value);
                            if is_default {
                                patch.set_default(slot);
                            }
                        }
                    }
                    store.merge(cells, &patch).unwrap();
                }
                let mut tile_cells = vec![0.0; TILE_CELLS];
                let mut kinds = [0; 2];
                for row in 0..grid.tile_rows() {
                    for col in 0..grid.tile_cols() {
                        let tile = Tile { row, col };
                        for band in 0..2 {
                            let any = store.read_tile(band, tile, &mut tile_cells).unwrap();
                            for (at, &found) in tile_cells.iter().enumerate() {
                                let at = at as u32;
                                let cell = Cell {
                                    row: row * TILE_SIZE + at / TILE_SIZE,
                                    col: col * TILE_SIZE + at % TILE_SIZE,
                                };
                                let of = |i: usize| {
                                    let rank = cells[i].rank(cell)?;
                                    let (value, is_default) = given(i, cell)?;
                                    Some(((is_default, rank == Rank::Edge, i), value))
                                };
                                let best = (0..3).filter_map(of).min_by_key(|(key, _)| *key);
                                let expected = best.map_or(NODATA, |(_, value)| value);
                                assert_eq!(if any { found } else { NODATA }, expected);
                                if let Some(((is_default, ..), _)) = best {
                                    kinds[usize::from(is_default)] += 1;
                                }
                            }
                        }
                    }
                }
                assert!(kinds.iter().all(|&n| n > 1000), "{kinds:?}");
            }
        }
    }
}

/// DM-30: behind a matrix the metrics that stream keep to the points of the core, whatever
/// the buffer of the queries, and their values are put together.
#[test]
fn behind_a_matrix_no_buffer_is_taken() {
    let queries = [[0.0, 0.0, 9.0, 9.0], [5.0, 5.0, 20.0, 20.0]]
        .map(|[a, b, c, d]| Query::Rectangle(BoundingBox::new(a, b, c, d).unwrap()));
    let all = Source {
        stem: "f".into(),
        bounds: BoundingBox::new(0.0, 0.0, 30.0, 30.0).unwrap(),
    };
    let cutting = Cutting {
        queries: &queries,
        buffer: Buffer::new(3.0, []).unwrap(),
        ..Cutting::default()
    };
    let chunks = Chunks::new(vec![all], &cutting).unwrap();
    let same = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    let matrix = crate::pipeline::Matrix::new(same).unwrap();
    for is_moved in [false, true] {
        let moved = is_moved.then(|| Moved::new(matrix, [0.0; 2], 0.0));
        let merged = MergedCells::behind(&chunks, moved, 1.0, 1.0, false).unwrap();
        assert_eq!(merged.tells_queries(), !is_moved);
        for (index, chunk) in chunks.iter().enumerate() {
            let cells = merged.of(&chunk).unwrap();
            assert_eq!(cells.takes_buffer(), !is_moved);
            // The cell of a point of the buffer that is no cell of the query.
            let beside = cells.cell(11.5, 11.5).filter(|_| index == 0);
            if let Some(cell) = beside {
                assert_eq!(cells.query_of(cell), is_moved.then_some(0));
            }
        }
    }
}

fn in_any_order(of_queries: bool) {
    let boxes: Vec<[f64; 4]> = (0..6)
        .map(|i| {
            let from = |k| 500.5 + (seed(3, i, 0, k) % 20) as f64;
            [from(0), from(1), from(0) + 14.0, from(1) + 14.0]
        })
        .chain([[0.5, 599.5, 1.5, 600.5], [599.5, 0.5, 600.5, 1.5]])
        .collect();
    let chunks = match of_queries {
        false => chunks(&boxes),
        true => {
            let of =
                |b: &[f64; 4]| Query::Rectangle(BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap());
            let queries: Vec<Query> = boxes.iter().map(of).collect();
            let cutting = Cutting {
                queries: &queries,
                buffer: Buffer::new(1.0, []).unwrap(),
                ..Cutting::default()
            };
            let all = Source {
                stem: "f".into(),
                bounds: BoundingBox::new(0.0, 0.0, 700.0, 700.0).unwrap(),
            };
            Chunks::new(vec![all], &cutting).unwrap()
        }
    };
    let merged = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
    assert_eq!(merged.tells_queries(), of_queries);
    let (grid, cells) = cells(&chunks);
    assert_eq!((grid.tile_rows(), grid.tile_cols()), (2, 2));
    // What a chunk gives to a cell: a value, no-data, or nothing.
    let gives = |chunk: usize, cell: Cell| {
        let draw = seed(1, chunk as u64, cell.row.into(), cell.col.into());
        let near = cell.row.abs_diff(75) < 60 && cell.col.abs_diff(515) < 60;
        match draw % 5 {
            _ if !near => None,
            0 => None,
            1 => Some(NODATA),
            _ => Some((draw / 5 % 100) as f32 - 50.0),
        }
    };
    let layout = || Layout::new(grid, RULES).unwrap().of_queries(of_queries);
    let columns = if of_queries { 8 } else { 5 };
    assert_eq!(layout().bytes(), 4 * columns * (TILE_CELLS as u64) * 4);
    let run = |store: &Store, order: &[usize], threads: usize| {
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    while let Some(&i) = order.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let of_chunk = &cells[i];
                        let given = || {
                            let all = of_chunk.block().cells();
                            all.filter_map(|cell| Some((cell, gives(i, cell)?)))
                        };
                        let mut patch = if i % 2 == 0 {
                            Patch::of_block(store.layout(), of_chunk.block().clone())
                        } else {
                            Patch::of_cells(store.layout(), given().map(|(c, _)| c).collect())
                        };
                        for (cell, value) in given() {
                            let slot = patch.slot(cell).unwrap();
                            (0..RULES.len()).for_each(|band| patch.add(band, slot, value));
                        }
                        store.merge(of_chunk, &patch).unwrap();
                    }
                });
            }
        });
    };
    let compare = |store: &Store| {
        let mut tile_cells = vec![0.0; TILE_CELLS];
        let mut several = 0;
        for (band, (name, rule)) in RULES.into_iter().enumerate() {
            assert_eq!(store.band_name(band), name);
            for (row, col) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let tile = Tile { row, col };
                let any = store.read_tile(band, tile, &mut tile_cells).unwrap();
                let [rows, cols] = grid.tile_extent(tile);
                let near = |at: &u32, middle: u32| at.abs_diff(middle) < 70;
                for row in rows.filter(|row| near(row, 75)) {
                    for col in cols.clone().filter(|col| near(col, 515)) {
                        let cell = Cell { row, col };
                        let of = |(i, c): (usize, &ChunkCells)| {
                            c.block().contains(cell).then(|| gives(i, cell)).flatten()
                        };
                        let given: Vec<f32> = cells.iter().enumerate().filter_map(of).collect();
                        several += usize::from(given.len() > 1);
                        let at = (row % TILE_SIZE * TILE_SIZE + col % TILE_SIZE) as usize;
                        let found = if any { tile_cells[at] } else { NODATA };
                        // Alone, a value that is none still counts as a point.
                        let mut alone = given.iter().map(|&v| expected(rule, &[v]));
                        let expected = match of_queries {
                            true => alone.find(|&v| v != NODATA).unwrap_or(NODATA),
                            false => expected(rule, &given),
                        };
                        assert_eq!(found, expected, "{name} {cell:?}");
                    }
                }
            }
        }
        assert!(several > 100, "{several}");
    };
    let directory = Directory::new(&format!("raster-store-{of_queries}"));
    for (round, threads) in [1, 2, 8].into_iter().enumerate() {
        let mut order: Vec<usize> = (0..cells.len()).collect();
        order.sort_by_key(|&i| seed(round as u64, i as u64, 0, 0));
        let store = Store::in_memory(layout());
        run(&store, &order, threads);
        compare(&store);
        assert!(store.peak() <= store.layout().bytes());
        let store = Store::with_scratch(layout(), 0, scratch(&directory));
        assert!(store.layout().spills(0));
        run(&store, &order, threads);
        assert!(store.peak() <= MIN_MEMORY, "{}", store.peak());
        assert_eq!(store.layout().memory(0), MIN_MEMORY);
        compare(&store);
    }
    #[cfg(unix)]
    assert_eq!(std::fs::read_dir(&directory.0).unwrap().count(), 0);
}

/// Merges one cell of a chunk.
fn give(store: &Store, cells: &ChunkCells, cell: Cell, values: &[f32]) -> std::io::Result<()> {
    let mut patch = Patch::of_cells(store.layout(), vec![cell]);
    for band in 0..store.band_count() {
        values.iter().for_each(|&v| patch.add(band, 0, v));
    }
    store.merge(cells, &patch)
}

fn value(store: &Store, band: usize, cell: Cell) -> f32 {
    let mut cells = vec![0.0; TILE_CELLS];
    let tile = Tile {
        row: cell.row / TILE_SIZE,
        col: cell.col / TILE_SIZE,
    };
    if !store.read_tile(band, tile, &mut cells).unwrap() {
        return NODATA;
    }
    cells[(cell.row % TILE_SIZE * TILE_SIZE + cell.col % TILE_SIZE) as usize]
}

/// Values that comparisons do not order, and counts that 32 bits of a float do
/// not hold, are the same in any order.
#[test]
fn zeros_numbers_that_are_none_and_large_counts() {
    let chunks = chunks(&[[0.5, 0.5, 9.5, 9.5], [0.5, 0.5, 9.5, 9.5]]);
    let (grid, cells) = cells(&chunks);
    let cell = Cell { row: 3, col: 4 };
    for order in [[0, 1], [1, 0]] {
        let store = Store::in_memory(Layout::new(grid, RULES).unwrap());
        for i in order {
            give(
                &store,
                &cells[i],
                cell,
                &[[0.0, f32::NAN], [f32::NAN, -0.0]][i],
            )
            .unwrap();
        }
        assert_eq!(value(&store, 0, cell).to_bits(), 0.0f32.to_bits());
        assert_eq!(value(&store, 1, cell).to_bits(), (-0.0f32).to_bits());
        assert_eq!(value(&store, 2, cell), 4.0);
        // A metric may give what is no number (V156): it is a value.
        assert!(value(&store, 3, cell).is_nan());
        assert_eq!(value(&store, 0, Cell { row: 3, col: 5 }), NODATA);
    }
    // One more than an f32 can count.
    assert_eq!(Merge::Count.reduce(1 << 24, 1), (1 << 24) + 1);
    assert_eq!(Merge::Count.reduce(u32::MAX, 9), u32::MAX);
}

/// A raster far larger than any memory costs what is written in it.
#[test]
fn a_store_holds_the_tiles_that_have_values() {
    let chunks = chunks(&[[0.5, 0.5, 3e9, 3e9], [10.5, 10.5, 12.5, 12.5]]);
    let (grid, cells) = cells(&chunks);
    let layout = Layout::new(grid, RULES).unwrap();
    assert!(layout.spills(STORE_MEMORY) && layout.memory(STORE_MEMORY) == STORE_MEMORY);
    let directory = Directory::new("raster-sparse");
    let store = Store::with_scratch(layout, 0, scratch(&directory));
    for row in [0, 1_000_000_000, 2_999_999_999] {
        give(&store, &cells[0], Cell { row, col: row }, &[1.0]).unwrap();
    }
    for row in [0, 1_000_000_000, 2_999_999_999] {
        assert_eq!(value(&store, 3, Cell { row, col: row }), 1.0);
    }
    assert_eq!(
        value(
            &store,
            3,
            Cell {
                row: 9,
                col: 1 << 30
            }
        ),
        NODATA
    );
    // A patch of values that are none makes no tile.
    let before = store.peak();
    give(
        &store,
        &cells[0],
        Cell {
            row: 5000,
            col: 5000,
        },
        &[],
    )
    .unwrap();
    assert_eq!(store.peak(), before);
}

/// A full disk is an error of the run: the store gives it again, to every
/// thread, and no raster is read.
#[test]
fn a_full_disk_ends_the_store() {
    let chunks = chunks(&[[0.5, 0.5, 3000.5, 3000.5]]);
    let (grid, cells) = cells(&chunks);
    let directory = Directory::new("raster-full");
    let full = ScratchFile::unwritable(&directory.0.join("full"));
    let store = Store::with_scratch(Layout::new(grid, RULES).unwrap(), 0, full);
    // Two of the four bands fit.
    let error = give(&store, &cells[0], Cell { row: 1, col: 1 }, &[1.0]).unwrap_err();
    assert!(
        error.to_string().contains("a scratch file in 'full'"),
        "{error}"
    );
    let failed = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for i in 0..8 {
            let (store, cells, failed) = (&store, &cells[0], &failed);
            scope.spawn(move || {
                let cell = Cell {
                    row: 600 * (i % 5),
                    col: 1,
                };
                let again = give(store, cells, cell, &[1.0]).unwrap_err();
                assert!(again.to_string().contains("'full'"), "{again}");
                failed.fetch_add(1, Ordering::Relaxed);
            });
        }
    });
    assert_eq!(failed.into_inner(), 8);
    assert!(give(&store, &cells[0], Cell { row: 1, col: 1 }, &[]).is_err());
    let mut tile = vec![0.0; TILE_CELLS];
    assert!(
        store
            .read_tile(0, Tile { row: 0, col: 0 }, &mut tile)
            .is_err()
    );
}

/// A thread that panics while it writes a tile leaves a part of its cells there:
/// the store has failed for all.
#[test]
fn a_panic_ends_the_store() {
    let chunks = chunks(&[[0.5, 0.5, 9.5, 9.5]]);
    let (grid, cells) = cells(&chunks);
    let store = Store::in_memory(Layout::new(grid, RULES).unwrap());
    let cell = Cell { row: 1, col: 1 };
    give(&store, &cells[0], cell, &[1.0]).unwrap();
    std::thread::scope(|scope| {
        let panics = scope.spawn(|| store.panic_in(cell));
        assert!(panics.join().is_err());
    });
    let error = give(&store, &cells[0], cell, &[1.0]).unwrap_err();
    assert!(error.to_string().contains("panicked"), "{error}");
    let mut tile = vec![0.0; TILE_CELLS];
    let read = store.read_tile(0, Tile { row: 0, col: 0 }, &mut tile);
    assert!(read.is_err());
}

#[test]
fn what_a_store_takes() {
    let grid = |side: f64| cells(&chunks(&[[0.5, 0.5, side, side]])).0;
    let tile = 4 * TILE_CELLS as u64;
    let bytes = |side: f64, rules: &[(&str, Merge)]| {
        let layout = Layout::new(grid(side), rules.iter().copied()).unwrap();
        layout.bytes()
    };
    assert_eq!(bytes(511.5, &RULES[..1]), tile);
    assert_eq!(bytes(512.5, &RULES[..1]), 4 * tile);
    assert_eq!(bytes(511.5, &RULES[3..]), 2 * tile);
    assert_eq!(bytes(511.5, &RULES[3..]), MIN_MEMORY);
    let mib = |n: u64| n << 20;
    assert_eq!(store_memory(mib(8192), 1), mib(256));
    assert_eq!(store_memory(mib(1024), 4), mib(64));
    assert_eq!(store_memory(mib(16), 9), MIN_MEMORY);
    let none: [(&str, Merge); 0] = [];
    assert!(Layout::new(grid(1.5), none).is_err());
    let layout = Layout::new(grid(511.5), RULES).unwrap();
    assert_eq!(layout.memory(STORE_MEMORY), 5 * tile);
    assert!(!layout.spills(STORE_MEMORY));
    let block = Block {
        rows: 0..10,
        cols: 5..10,
    };
    assert_eq!(Patch::of_block(&layout, block.clone()).bytes(), 4 * 50 * 4);
    assert_eq!(Patch::bytes_of_block(&layout, &block), 4 * 50 * 4);
    let huge = Block {
        rows: 0..u32::MAX,
        cols: 0..u32::MAX,
    };
    assert_eq!(Patch::bytes_of_block(&layout, &huge), u64::MAX);
    let one = vec![Cell { row: 1, col: 1 }; 7];
    assert_eq!(Patch::of_cells(&layout, one).bytes(), 8 + 4 * 4);
    // Shares of the work of a batch.
    let mut a = Patch::of_block(&layout, block);
    let mut b = a.clone();
    (0..4).for_each(|band| a.add(band, 0, 1.0));
    (0..4).for_each(|band| b.add(band, 0, 2.0));
    (0..4).for_each(|band| b.add(band, 1, 3.0));
    a.merge(&b);
    let bits = |band: usize| [a.bits(band)[0], a.bits(band)[1]];
    let of = |v: [f32; 2]| v.map(f32::to_bits);
    assert_eq!(bits(0), of([2.0, 3.0]));
    assert_eq!(bits(1), of([1.0, 3.0]));
    assert_eq!(bits(2), [2, 1]);
    assert_eq!(bits(3), of([1.0, 3.0]));
}

/// A patch that takes another in, with what it gives back, is worth the two.
#[test]
fn a_patch_takes_another_in() {
    let chunks = chunks(&[[0.0, 0.0, 700.0, 700.0]]);
    let (grid, cells) = cells(&chunks);
    let bands = RULES[..3]
        .iter()
        .map(|&(name, rule)| (name.to_owned(), rule));
    let layout = Layout::new(grid, bands).unwrap();
    let points = |salt: u64| {
        // Around the corner of four tiles; every second cell of one is in the other.
        let of = |i: u64| {
            let n = seed(salt, i, 0, 0);
            let [row, col] = [n % 40, n / 40 % 40].map(|v| 490 + v as u32);
            (Cell { row, col }, (n / 1600 % 100) as f32 - 50.0)
        };
        (0..900).map(of).collect::<Vec<_>>()
    };
    let filled = |mut patch: Patch, points: &[(Cell, f32)]| {
        for &(cell, value) in points {
            if let Some(slot) = patch.slot(cell) {
                (0..3).for_each(|band| patch.add(band, slot, value));
            }
        }
        patch
    };
    let of_cells = |points: &[(Cell, f32)]| {
        let patch = Patch::of_cells(&layout, points.iter().map(|&(cell, _)| cell).collect());
        filled(patch, points)
    };
    let raster = |patches: &[&Patch]| {
        let store = Store::in_memory(layout.clone());
        for patch in patches {
            store.merge(&cells[0], patch).unwrap();
        }
        let mut out = Vec::new();
        for (band, tile) in (0..3).flat_map(|b| (0..4).map(move |t| (b, t))) {
            let tile = Tile {
                row: tile / 2,
                col: tile % 2,
            };
            let mut values = vec![NODATA; TILE_CELLS];
            store.read_tile(band, tile, &mut values).unwrap();
            out.extend(values);
        }
        out
    };
    let (one, other) = (points(1), points(2));
    let block = |side: u32| Block {
        rows: 490..490 + side,
        cols: 490..490 + side,
    };
    let inside = |points: &[(Cell, f32)], side: u32| {
        let ends = 490 + side;
        let points = points.iter().filter(|(c, _)| c.row < ends && c.col < ends);
        points.copied().collect::<Vec<_>>()
    };
    for side in [40, 30] {
        let first = filled(Patch::of_block(&layout, block(side)), &inside(&one, side));
        let second = of_cells(&other);
        let mut both = first.clone();
        let rest = both.absorb(&layout, &second);
        assert_eq!(rest.is_none(), side == 40);
        let patches: Vec<_> = [&both].into_iter().chain(&rest).collect();
        assert!(raster(&patches) == raster(&[&first, &second]), "{side}");
        assert!(raster(&[&both]) != raster(&[&first]));
    }
}

/// A cloud of points at these places, all of which count and have a Z of their own.
pub(super) fn cloud_of(places: &[[f64; 2]]) -> lasrust_core::PointCloud {
    use lasrust_core::{Column, PointCloud, Scaling, Schema};

    let step = Scaling::new(0.001, 0.0).unwrap();
    let of = |axis: usize| -> Column {
        let stored = places.iter().map(|place| step.stored(place[axis]).unwrap());
        stored.collect::<Vec<i32>>().into()
    };
    let z: Vec<i32> = (0..places.len() as i32).map(|i| i * 7 % 1000).collect();
    let columns = vec![of(0), of(1), z.into()];
    PointCloud::from_columns(
        Schema::new(step, step, step),
        columns,
        vec![0; places.len()],
    )
    .unwrap()
}

/// What `Cloud::whole` gives for the cells of a chunk, by the bits of its bands, and how
/// often it asked whether to go on.
fn whole(
    chunks: &Chunks,
    place: usize,
    cloud: &lasrust_core::PointCloud,
    (res, window): (f64, f64),
    (threads, spare): (usize, u64),
) -> (Vec<(Cell, [u32; 2])>, usize) {
    let merged = MergedCells::new(chunks, res, window, false).unwrap();
    let cells = merged.of(&chunks.get(place).unwrap()).unwrap();
    let names = ["count", "z_mean"].map(str::to_owned);
    let set = lasrust_algo::MetricSet::parse(&names).unwrap();
    let metrics = Metrics::new(&names, set, false, None);
    let layout = metrics.layout(*merged.grid()).unwrap();
    let cloud = Cloud {
        points: cloud,
        filter: None,
        metrics: &metrics,
        cells: &cells,
        layout: &layout,
    };
    let asked = AtomicUsize::new(0);
    let check = || {
        asked.fetch_add(1, Ordering::Relaxed);
        Ok::<_, ()>(())
    };
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
    let patch = pool
        .build()
        .unwrap()
        .install(|| cloud.whole(spare, check).unwrap());
    let found = cells.block().cells().filter_map(|cell| {
        let slot = patch.slot(cell)?;
        let bits = [0, 1].map(|band| patch.bits(band)[slot]);
        (bits != [NODATA.to_bits(); 2]).then_some((cell, bits))
    });
    (found.collect(), asked.into_inner())
}

/// FX-15: the cells of a window are those that the points reach, each for itself, when
/// the points lie close, far apart with empty rows and columns between, or all in one
/// cell.
#[test]
fn a_window_counts_each_point_in_each_cell_that_it_meets() {
    let chunks = chunks(&[[0.0, 0.0, 60.0, 300.0], [10.0, 20.0, 50.0, 40.0]]);
    let draw = |i: u64, k: u64, most: f64| (seed(7, i, k, 0) % 100_000) as f64 / 1e5 * most;
    let near = |x: f64, y: f64, spread: f64, n: u64| {
        (0..n).map(move |i| [x + draw(i, 0, spread), y + draw(i, 1, spread)])
    };
    let apart: Vec<[f64; 2]> = near(3.0, 290.0, 6.0, 20)
        .chain(near(48.0, 160.0, 9.0, 20))
        .chain(near(20.0, 25.0, 12.0, 30))
        .chain([[0.0, 0.0], [60.0, 300.0], [30.0, 40.0]])
        .collect();
    let dense: Vec<_> = near(30.0, 30.0, 1.0, 50).collect();
    let mut compared = 0;
    for places in [&apart, &dense, &Vec::new()] {
        let cloud = cloud_of(places);
        let sizes = [
            (1.0, 1.0),
            (1.0, 3.0),
            (2.0, 7.5),
            (1.0, 20.0),
            (5.0, 6.0),
            (20.0, 1e7),
            (20.0, 1e13),
        ];
        for (res, window) in sizes {
            for place in 0..chunks.len() {
                let merged = MergedCells::new(&chunks, res, window, false).unwrap();
                let cells = merged.of(&chunks.get(place).unwrap()).unwrap();
                let mut expected = std::collections::BTreeMap::<_, Vec<usize>>::new();
                for (point, &[x, y]) in places.iter().enumerate() {
                    let met: Vec<Cell> = if cells.has_window() {
                        cells.window(x, y).cells().collect()
                    } else {
                        cells.cell(x, y).into_iter().collect()
                    };
                    for cell in met {
                        if cells.block().contains(cell) && cells.rank(cell).is_some() {
                            let key = (cell.row, cell.col);
                            expected.entry(key).or_default().push(point);
                        }
                    }
                }
                let expected: Vec<_> = expected
                    .into_iter()
                    .map(|((row, col), points)| {
                        let z = points.iter().map(|&i| (i * 7 % 1000) as f64 * 0.001);
                        let mean = z.sum::<f64>() / points.len() as f64;
                        (Cell { row, col }, points.len() as f32, mean as f32)
                    })
                    .collect();
                for (threads, spare) in [(1, 0), (3, 0), (3, 4_000)] {
                    let (found, _) = whole(&chunks, place, &cloud, (res, window), (threads, spare));
                    assert_eq!(found.len(), expected.len(), "{res} {window} {place}");
                    for ((cell, bits), (of, count, mean)) in found.iter().zip(&expected) {
                        let [n, z] = bits.map(f32::from_bits);
                        assert_eq!((cell, n), (of, *count), "{res} {window} {place}");
                        assert!((z - mean).abs() < 1e-6, "{cell:?}: {z} {mean}");
                    }
                    compared += found.len();
                }
            }
        }
    }
    assert!(compared > 3_000, "{compared}");
}

/// EN-45: a large window is asked by the work that it does whether to go on, not by its
/// rows.
#[test]
#[cfg_attr(miri, ignore = "it takes too long")]
fn a_large_window_can_be_stopped() {
    let chunks = chunks(&[[0.0, 0.0, 20.0, 20.0]]);
    let places: Vec<[f64; 2]> = (0..3_200)
        .map(|i| [0, 1].map(|k| (seed(7, i, k, 0) % 20_000) as f64 / 1e3))
        .collect();
    let (cells, asked) = whole(&chunks, 0, &cloud_of(&places), (1.0, 41.0), (1, 0));
    // Each cell has most of the points: more than a million looks, in 21 rows.
    assert!(cells.len() >= 400);
    let looks: f32 = cells.iter().map(|(_, bits)| f32::from_bits(bits[0])).sum();
    assert!(looks > 1.1e6, "{looks}");
    assert!(asked > 3, "{asked}, {looks}");
}
