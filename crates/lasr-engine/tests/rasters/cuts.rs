//! What a chunk writes, in the cases of DM-30 to DM-33 that a whole raster does
//! not show.

use std::collections::BTreeMap;

use lasr_core::{BoundingBox, Cell, NODATA, ReadTiles, Scaling};
use lasr_engine::pipeline::Query;
use lasr_engine::plan::{self, Buffer, Chunks, Cutting};
use lasr_engine::raster::{FileCells, MergedCells, Rank};

use super::engine::{How, Points, Raster, Source, cells_of, merged, of_file};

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
    // The second crosses the box of the file.
    for (x, y) in [(20.0, 20.0), (38.0, 20.0)] {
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
        // The buffer gives a point to every cell that is not blank and not
        // outside the file; a metric that streams has those with a core point.
        let not_blank = valid("z_mean", 5.0);
        assert!(not_blank.iter().filter(|&&v| v).count() > 100);
        let with_a_point = valid("count", 0.0);
        let both = with_a_point.iter().zip(&not_blank);
        let expected: Vec<bool> = both.map(|(a, b)| *a && *b).collect();
        assert_ne!(expected, with_a_point);
        assert_eq!(valid("count", 5.0), expected);
        assert_eq!(valid("max", 0.3), expected);
    }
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

/// A point on a south edge that lies on a cell line is in the last row of a
/// file at a buffer of 0, and with one in a cell of the buffer, so in no file
/// (DM-33); a point of the buffer is in no cell either.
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
    for (buffer, count) in [(0.0, 2.0), (0.4, 1.0), (3.0, 1.0)] {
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
    assert!(files.of(&chunk).unwrap().is_none());
    // A merged raster is that of the catalog, and the chunk writes nothing.
    let cells = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
    assert_eq!(cells.grid().xmax(), 31.0);
    let of_chunk = cells.of(&chunk).unwrap();
    assert!(of_chunk.block().is_empty());
}
