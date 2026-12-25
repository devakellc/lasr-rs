//! What a chunk writes, in the cases of DM-30 to DM-33 that a whole raster does
//! not show.

use std::collections::BTreeMap;

use lasr_core::{BoundingBox, Cell, NODATA, ReadTiles, Scaling};
use lasr_engine::pipeline::Query;
use lasr_engine::plan::{self, Buffer, Chunks, Cutting};
use lasr_engine::raster::{FileCells, MergedCells, Rank};

use super::engine::{How, Points, Raster, Source, cells_of, merged, of_file};
use super::random::Rng;

/// Points of these X, Y and Z in steps of 0.01.
fn source(points: &[[f64; 3]]) -> Source {
    let scaling = [Scaling::new(0.01, 0.0).unwrap(); 2];
    let stored = |axis: usize| {
        points
            .iter()
            .map(move |p| scaling[0].stored(p[axis]).unwrap())
    };
    vec![Points {
        scaling,
        x: stored(0).collect(),
        y: stored(1).collect(),
        values: BTreeMap::from([("Z".into(), points.iter().map(|p| p[2]).collect())]),
    }]
}

fn declared(boxes: &[[f64; 4]]) -> Vec<plan::Source> {
    let of = |(i, &[xmin, ymin, xmax, ymax]): (usize, &[f64; 4])| plan::Source {
        stem: format!("f{i}"),
        bounds: BoundingBox::new(xmin, ymin, xmax, ymax).unwrap(),
    };
    boxes.iter().enumerate().map(of).collect()
}

/// The value of the cell that a place is in.
fn at(raster: &dyn ReadTiles, band: usize, x: f64, y: f64) -> f32 {
    let grid = raster.grid();
    let cell = grid.cell(x, y).unwrap();
    cells_of(raster, band)[grid.index(cell) as usize]
}

/// The mask of a circle holds for a metric that streams as for another, with a
/// buffer, and there is none without (DM-31).
#[test]
fn a_circle_is_masked_whatever_the_metric() {
    let points: Vec<[f64; 3]> = (0..1600)
        .map(|i| [f64::from(i % 40) + 0.5, f64::from(i / 40) + 0.5, 1.0])
        .collect();
    let sources = [source(&points)];
    let declared = declared(&[[0.0, 0.0, 40.0, 40.0]]);
    let mut differ = false;
    // The second crosses the box of the file, and the third has a rim that few points of
    // its own reach.
    for (x, y) in [(20.0, 20.0), (38.0, 20.0), (20.0, 20.8)] {
        let queries = [Query::Circle { x, y, radius: 10.0 }];
        let valid = |method: &str, buffer: f64| {
            let raster = Raster::new(1.0, 1.0, &[method]);
            let cutting = Cutting {
                queries: &queries,
                buffer: Buffer::new(buffer, []).unwrap(),
                ..Cutting::default()
            };
            let chunks = Chunks::new(declared.clone(), &cutting).unwrap();
            let store = merged(&chunks, &sources, &raster, &How::default());
            assert_eq!(
                store.grid().xmin(),
                x - 11.0 + f64::from(u8::from(x > 10.0))
            );
            cells_of(&store, 0)
                .iter()
                .map(|&v| v != NODATA)
                .collect::<Vec<bool>>()
        };
        // The buffer gives a point to every cell that is not blank and not outside the
        // file, also for a metric that streams (D394). A smaller one gives it to some.
        let not_blank = valid("z_mean", 5.0);
        assert!(not_blank.iter().filter(|&&v| v).count() > 100);
        assert_eq!(valid("count", 5.0), not_blank);
        let with_a_point = valid("count", 0.0);
        let both = with_a_point.iter().zip(&not_blank);
        let of_core: Vec<bool> = both.map(|(a, b)| *a && *b).collect();
        assert_ne!(of_core, with_a_point);
        differ |= of_core != not_blank;
        let with_little = valid("max", 0.3);
        let all = of_core.iter().zip(&with_little).zip(&not_blank);
        assert!(all.into_iter().all(|((a, b), c)| a <= b && b <= c));
    }
    assert!(differ);
    // One that holds the box of the file is that box, without a mask
    // (DM-19), which would blank a cell at a corner.
    let queries = [Query::Circle {
        x: 20.3,
        y: 11.2,
        radius: 35.25,
    }];
    let cutting = Cutting {
        queries: &queries,
        buffer: Buffer::new(5.0, []).unwrap(),
        ..Cutting::default()
    };
    let chunks = Chunks::new(declared, &cutting).unwrap();
    let raster = Raster::new(1.0, 1.0, &["z_mean"]);
    let store = merged(&chunks, &sources, &raster, &How::default());
    let cells = cells_of(&store, 0);
    assert_eq!(cells.iter().filter(|&&v| v != NODATA).count(), 1600);
}

/// A point on a south edge that lies on a cell line is in the last row of a file, also
/// where its window has a cell of the buffer there (DM-29), but not where the file of
/// another chunk has that cell and its points.
#[test]
fn the_cells_of_the_buffer_are_in_no_file() {
    let sources = [source(&[
        [5.5, 10.0, 1.0],
        [5.5, 10.5, 1.0],
        [5.5, 15.5, 1.0],
    ])];
    let raster = Raster::new(1.0, 1.0, &["count"]);
    let of_buffer = |buffer: f64| {
        let cutting = Cutting {
            buffer: Buffer::new(buffer, []).unwrap(),
            ..Cutting::default()
        };
        let boxes = [[0.0, 10.0, 10.0, 20.0]];
        let chunks = Chunks::new(declared(&boxes), &cutting).unwrap();
        let chunk = chunks.get(0).unwrap();
        of_file(&chunk, chunks.buffer(), &sources, &raster).unwrap()
    };
    let place = |buffer: f64, boxes: &[[f64; 4]]| {
        let cutting = Cutting {
            buffer: Buffer::new(buffer, []).unwrap(),
            ..Cutting::default()
        };
        let chunks = Chunks::new(declared(boxes), &cutting).unwrap();
        let chunk = |place| chunks.get(place).unwrap();
        let files = FileCells::new(chunks.buffer(), 1.0, 1.0);
        let others: Vec<_> = (1..chunks.len()).map(chunk).collect();
        let cells = files.of(&chunk(0), &others).unwrap().unwrap();
        cells.cell(5.5, 10.0).map(|cell| cell.row)
    };
    let first = [0.0, 10.0, 10.0, 20.0];
    for buffer in [0.4, 3.0] {
        // Beside it, below it, and below it but farther than the buffer reaches.
        assert_eq!(place(buffer, &[first, [11.0, 0.0, 20.0, 9.9]]), Some(10));
        assert_eq!(place(buffer, &[first, [0.0, 0.0, 10.0, 9.9]]), None);
    }
    assert_eq!(place(0.2, &[first, [0.0, 0.0, 10.0, 9.6]]), Some(10));
    for (buffer, count) in [(0.0, 2.0), (0.4, 2.0), (3.0, 2.0)] {
        let file = of_buffer(buffer);
        assert_eq!(file.grid().ymin(), 10.0);
        assert_eq!(at(&file, 0, 5.5, 10.5), count, "a buffer of {buffer}");
        assert_eq!(at(&file, 0, 5.5, 15.5), 1.0);
    }
}

/// With `independent_files` a value of an aligned core region wins over one of
/// the closed box alone, whatever the order, and no cell is written that only a
/// window reaches.
#[test]
fn independent_files_rank_their_cells() {
    // The south edge of the first lies on a cell line, so that its point there
    // is in the row of the second.
    let boxes = [[0.5, 10.0, 9.5, 19.5], [0.5, 0.5, 9.5, 9.9]];
    let sources = [
        source(&[[5.5, 10.0, 100.0], [5.5, 15.5, 7.0], [2.5, 10.0, 50.0]]),
        source(&[[5.5, 9.5, 1.0], [5.5, 9.25, 3.0]]),
    ];
    let raster = Raster::new(1.0, 1.0, &["z_mean"]);
    let chunks = Chunks::new(declared(&boxes), &Cutting::default()).unwrap();
    for order in [vec![0, 1], vec![1, 0]] {
        let how = How {
            order,
            independent: true,
            ..How::default()
        };
        let store = merged(&chunks, &sources, &raster, &how);
        assert_eq!(at(&store, 0, 5.5, 9.5), 2.0);
        // Where the second has no point, the one on the edge stays.
        assert_eq!(at(&store, 0, 2.5, 9.5), 50.0);
        // By place alone the first would win.
        let how = How {
            independent: false,
            ..how
        };
        let store = merged(&chunks, &sources, &raster, &how);
        assert_eq!(at(&store, 0, 5.5, 9.5), 100.0);
    }

    let cells = MergedCells::new(&chunks, 1.0, 5.0, true).unwrap();
    let first = cells.of(&chunks.get(0).unwrap()).unwrap();
    let grid = *cells.grid();
    let rank = |x: f64, y: f64| first.rank(grid.cell(x, y).unwrap());
    assert_eq!(rank(5.5, 10.5), Some(Rank::Core));
    assert_eq!(rank(5.5, 9.5), Some(Rank::Edge));
    assert_eq!(rank(5.5, 8.5), None);
    let cells = MergedCells::new(&chunks, 1.0, 5.0, false).unwrap();
    let first = cells.of(&chunks.get(0).unwrap()).unwrap();
    let rank = |x: f64, y: f64| first.rank(grid.cell(x, y).unwrap());
    // h is 2: the rows from 10 - 2 up.
    assert_eq!(rank(5.5, 9.5), Some(Rank::Core));
    assert_eq!(rank(5.5, 8.5), Some(Rank::Core));
    assert_eq!(rank(5.5, 6.5), None);
}

/// A point exactly at the end of the need counts, where the sum of the edge and
/// the need is below it in `f64` (EN-15).
#[test]
fn a_point_at_the_end_of_the_need_counts() {
    let mut at_the_end = 0;
    for step in 0..24 {
        let res = [0.1, 0.2][step % 2];
        let raster = Raster::new(res, 3.0 * res, &["z_mean", "count"]);
        let need = raster.need(false, false).unwrap().distance;
        let decimal = |v: f64| (v * 100.0).round() * 0.01;
        let edge = decimal(1000.0 + step as f64 * 0.7);
        let point = decimal(edge + need);
        let boxes = [[edge - 5.0, 0.0, edge, 5.0], [edge, 0.0, edge + 5.0, 5.0]];
        let sources = [
            source(&[[edge - 0.5, 2.5, 1.0], [edge - 0.01, 2.5, 2.0]]),
            source(&[[point, 2.5, 4.0], [edge + 3.0, 2.5, 8.0]]),
        ];
        let cutting = Cutting {
            buffer: raster.buffer(0.0, false, false),
            ..Cutting::default()
        };
        at_the_end += usize::from(point > edge + need);
        let chunks = Chunks::new(declared(&boxes), &cutting).unwrap();
        let found = merged(&chunks, &sources, &raster, &How::default());
        let one = Chunks::new(declared(&[[edge - 5.0, 0.0, edge + 5.0, 5.0]]), &cutting).unwrap();
        let all = [sources.into_iter().flatten().collect()];
        let whole = merged(&one, &all, &raster, &How::default());
        super::engine::assert_same(&found, &whole, &format!("an edge at {edge}"));
    }
    assert!(at_the_end > 0, "no point lies beyond the sum");
}

/// A point on an outer edge that the arithmetic of the grid puts beyond it by
/// its last bit is in the last column (V287).
#[test]
fn a_point_on_an_outer_edge_is_in_the_raster() {
    let (west, east) = (-20_860.0, -20_857.7);
    let boxes = [[west, -1.0, east, 1.0]];
    let sources = [source(&[[east, 0.5, 3.0], [west, 0.5, 5.0]])];
    let edge = sources[0][0].scaling[0].coordinate(sources[0][0].x[0]);
    let raster = Raster::new(0.1, 0.1, &["max", "count"]);
    let boxes = [[boxes[0][0], -1.0, edge, 1.0]];
    let chunks = Chunks::new(declared(&boxes), &Cutting::default()).unwrap();
    let store = merged(&chunks, &sources, &raster, &How::default());
    let grid = *store.grid();
    assert!(edge > grid.xmax() && edge - grid.xmax() < 1e-9);
    assert_eq!(grid.cell(edge, 0.5), None);
    let last = Cell {
        row: grid.cell(west, 0.5).unwrap().row,
        col: grid.ncols() - 1,
    };
    assert_eq!(cells_of(&store, 0)[grid.index(last) as usize], 3.0);
    // The same in the file of the chunk.
    let chunk = chunks.get(0).unwrap();
    let file = of_file(&chunk, Buffer::NONE, &sources, &raster).unwrap();
    super::engine::assert_same(&file, &store, "one chunk");
}

/// The files of chunks: every chunk with a core region has one, in the order of
/// the chunks, also without a point (V34); their cells overlap, and a point on
/// the edge that two share counts in both at a buffer of 0 (DM-33).
#[test]
fn the_files_of_chunks_and_what_they_share() {
    let sources = [source(&[[10.0, 5.0, 1.0], [2.5, 5.0, 2.0]])];
    let declared = declared(&[[0.0, 0.0, 30.0, 10.0]]);
    let raster = Raster::new(1.0, 1.0, &["count"]);
    let cutting = Cutting {
        chunk: 10.0,
        ..Cutting::default()
    };
    let chunks = Chunks::new(declared.clone(), &cutting).unwrap();
    let files = FileCells::new(chunks.buffer(), 1.0, 1.0);
    let grids: Vec<_> = chunks
        .iter()
        .map(|chunk| files.grid(&chunk).unwrap().unwrap())
        .collect();
    // Chunks of no width at the outer lines, as DM-28 aligns their grid.
    assert_eq!(grids.len(), chunks.len());
    let mut with_the_point = 0;
    let mut empty = 0;
    for (chunk, grid) in chunks.iter().zip(&grids) {
        let store = of_file(&chunk, chunks.buffer(), &sources, &raster).unwrap();
        assert_eq!(store.grid(), grid);
        if grid.cell(10.0, 5.0).is_some() {
            with_the_point += usize::from(at(&store, 0, 10.0, 5.0) == 1.0);
        }
        empty += usize::from(cells_of(&store, 0).iter().all(|&v| v == NODATA));
    }
    assert!(with_the_point >= 2, "{with_the_point}");
    assert!(empty >= 1, "{empty}");

    // A query that meets the file only through its buffer has none (EN-46).
    let queries = [Query::Rectangle(
        BoundingBox::new(31.0, 2.0, 34.0, 4.0).unwrap(),
    )];
    let cutting = Cutting {
        queries: &queries,
        buffer: Buffer::new(2.0, []).unwrap(),
        ..Cutting::default()
    };
    let chunks = Chunks::new(declared, &cutting).unwrap();
    let chunk = chunks.get(0).unwrap();
    let files = FileCells::new(chunks.buffer(), 1.0, 1.0);
    assert!(files.of(&chunk, &[]).unwrap().is_none());
    // A merged raster is that of the catalog, and the chunk writes nothing.
    let cells = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
    assert_eq!(cells.grid().xmax(), 31.0);
    let of_chunk = cells.of(&chunk).unwrap();
    assert!(of_chunk.block().is_empty());
}

/// A core point of a circle can fall in the row south of its aligned region: a
/// metric that streams counts it, and the block has room for it, but a circle
/// writes no value of another metric there (DM-30).
#[test]
fn the_southmost_point_of_a_circle() {
    let queries = [
        Query::Circle {
            x: 20.0,
            y: 20.0,
            radius: 5.0,
        },
        Query::Rectangle(BoundingBox::new(2.0, 2.0, 8.0, 8.0).unwrap()),
    ];
    let declared = declared(&[[0.0, 0.0, 40.0, 40.0]]);
    let sources = [source(&[[20.0, 15.0, 3.0], [20.0, 16.5, 4.0]])];
    let cutting = Cutting {
        queries: &queries,
        ..Cutting::default()
    };
    let chunks = Chunks::new(declared, &cutting).unwrap();
    let cells = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
    let cells = cells.of(&chunks.get(0).unwrap()).unwrap();
    let cell = cells.cell(20.0, 15.0).unwrap();
    assert!(cells.block().contains(cell));
    assert_eq!(cells.rank(cell), None);
    for (method, value) in [("count", 1.0), ("z_mean", NODATA)] {
        let raster = Raster::new(1.0, 1.0, &[method]);
        let store = merged(&chunks, &sources, &raster, &How::default());
        assert_eq!(at(&store, 0, 20.0, 15.0), value, "{method}");
    }
}

/// A point that several queries own counts once (DM-32, D403), whether few or many of
/// them meet, in any order of the chunks; `max` is that of all points of the queries.
#[test]
fn a_point_of_several_queries_counts_once() {
    let mut r = Rng(403);
    let points: Vec<[f64; 3]> = (0..1600)
        .map(|i| {
            let [x, y] = [i % 40, i / 40].map(|v| f64::from(v) + 0.25 * r.below(4) as f64);
            [x, y, r.below(100) as f64]
        })
        .collect();
    let sources = [source(&points)];
    let declared = declared(&[[0.0, 0.0, 40.0, 40.0]]);
    for count in [2, 5, 40] {
        let queries: Vec<Query> = (0..count)
            .map(|i| {
                let [x, y] = [0, 1].map(|_| r.below(120) as f64 / 4.0);
                if i % 2 == 0 {
                    let radius = 2.0 + r.below(20) as f64 / 4.0;
                    return Query::Circle { x, y, radius };
                }
                let [w, h] = [0, 1].map(|_| 1.0 + r.below(60) as f64 / 4.0);
                Query::Rectangle(BoundingBox::new(x, y, x + w, y + h).unwrap())
            })
            .collect();
        let cutting = Cutting {
            queries: &queries,
            ..Cutting::default()
        };
        let chunks = Chunks::new(declared.clone(), &cutting).unwrap();
        let is_in = |p: &[f64; 3]| {
            queries.iter().any(|query| match *query {
                Query::Circle { x, y, radius } => {
                    (p[0] - x).powi(2) + (p[1] - y).powi(2) <= radius * radius
                }
                Query::Rectangle(b) => {
                    b.xmin() <= p[0] && p[0] <= b.xmax() && b.ymin() <= p[1] && p[1] <= b.ymax()
                }
            })
        };
        let raster = Raster::new(4.0, 4.0, &["count", "max"]);
        for (product, batch) in [(false, 0), (true, 0), (true, 7)] {
            let how = How {
                order: r.shuffled(chunks.len()),
                threads: 3,
                batch,
                product,
                ..How::default()
            };
            let store = merged(&chunks, &sources, &raster, &how);
            let counted = cells_of(&store, 0);
            let counted: f32 = counted.iter().filter(|&&v| v != NODATA).sum();
            let own = points.iter().filter(|p| is_in(p));
            assert_eq!(counted, own.clone().count() as f32, "{count} {how:?}");
            let highest = cells_of(&store, 1).into_iter().fold(NODATA, f32::max);
            let expected = own.map(|p| p[2] as f32).fold(NODATA, f32::max);
            assert_eq!(highest, expected, "{count} {how:?}");
        }
    }
}

/// A cell that lies on the circle of the mask exactly is written (DM-31).
#[test]
fn the_mask_leaves_the_cells_on_its_line() {
    let queries = [Query::Circle {
        x: 20.0,
        y: 20.0,
        radius: 4.9,
    }];
    let cutting = Cutting {
        queries: &queries,
        buffer: Buffer::new(1.0, []).unwrap(),
        ..Cutting::default()
    };
    let chunks = Chunks::new(declared(&[[0.0, 0.0, 40.0, 40.0]]), &cutting).unwrap();
    let cells = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
    let cells = cells.of(&chunks.get(0).unwrap()).unwrap();
    assert_eq!(cells.grid().ncols(), 10);
    // 3, 4 and 5 from the middle.
    assert_eq!(cells.rank(Cell { row: 1, col: 2 }), Some(Rank::Core));
    assert_eq!(cells.rank(Cell { row: 0, col: 5 }), Some(Rank::Core));
    assert_eq!(cells.rank(Cell { row: 0, col: 4 }), None);
}

/// The grid of a run with queries holds all of them, whichever comes first
/// (DM-27).
#[test]
fn the_grid_holds_every_query() {
    let square = |x: f64, y: f64| {
        let square = BoundingBox::new(x, y, x + 2.25, y + 2.25).unwrap();
        Query::Rectangle(square)
    };
    let mut queries = [square(5.5, 20.5), square(12.5, 3.5), square(30.5, 14.5)];
    for _ in 0..3 {
        queries.rotate_left(1);
        let cutting = Cutting {
            queries: &queries,
            ..Cutting::default()
        };
        let chunks = Chunks::new(declared(&[[0.0, 0.0, 40.0, 40.0]]), &cutting).unwrap();
        let cells = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
        let grid = cells.grid();
        let found = [grid.xmin(), grid.ymin(), grid.xmax(), grid.ymax()];
        assert_eq!(found, [5.0, 3.0, 33.0, 23.0]);
    }
}

/// A point beyond the raster by less than the last bits of an edge is in it, on
/// each side (V287), and one that lies further out is in no cell.
#[test]
fn only_points_on_an_edge_are_put_in_the_raster() {
    let chunks = Chunks::new(declared(&[[0.5, 0.5, 9.5, 9.5]]), &Cutting::default()).unwrap();
    let cells = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
    let cells = cells.of(&chunks.get(0).unwrap()).unwrap();
    let cell = |x: f64, y: f64| cells.cell(x, y).map(|cell| (cell.row, cell.col));
    for (by, holds) in [(0.0, true), (1e-9, true), (1e-5, false), (0.3, false)] {
        let at = |cell| if holds { Some(cell) } else { None };
        assert_eq!(cell(-by, 5.5), at((4, 0)), "west by {by}");
        assert_eq!(cell(10.0 + by, 5.5), at((4, 9)), "east by {by}");
        assert_eq!(cell(5.5, -by), at((9, 5)), "south by {by}");
        assert_eq!(cell(5.5, 10.0 + by), at((0, 5)), "north by {by}");
    }
}

/// The row south of a file is written also when its east edge is the one that
/// the arithmetic of the grid leaves outside.
#[test]
fn a_south_edge_beside_an_outer_edge_that_is_rounded() {
    let east = -20_857.7;
    let sources = [
        source(&[[-20_859.05, 10.2, 7.0], [east, 12.0, 1.0]]),
        source(&[[-20_863.0, 5.0, 2.0]]),
    ];
    let edge = sources[0][0].scaling[0].coordinate(sources[0][0].x[1]);
    let south = sources[0][0].scaling[1].coordinate(sources[0][0].y[0]);
    let boxes = [
        [-20_860.0, south, edge, 12.0],
        [-20_863.0, 5.0, -20_862.0, 6.0],
    ];
    let raster = Raster::new(0.1, 0.1, &["z_mean"]);
    let chunks = Chunks::new(declared(&boxes), &Cutting::default()).unwrap();
    let store = merged(&chunks, &sources, &raster, &How::default());
    assert!(edge > store.grid().xmax());
    assert_eq!(at(&store, 0, -20_859.05, south), 7.0);
    // South of the aligned region of the file.
    let cells = MergedCells::new(&chunks, 0.1, 0.1, true).unwrap();
    let cells = cells.of(&chunks.get(0).unwrap()).unwrap();
    let cell = cells.cell(-20_859.05, south).unwrap();
    assert_eq!(cells.rank(cell), Some(Rank::Edge));
}
