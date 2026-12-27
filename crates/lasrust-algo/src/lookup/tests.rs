use super::*;

/// SplitMix64.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, end: u32) -> u32 {
        (self.next() % u64::from(end)) as u32
    }
}

/// A raster of cells that need not be square, and what a chunk has of it.
#[derive(Clone)]
struct Window {
    origin: [f64; 2],
    side: [f64; 2],
    size: [u32; 2],
    /// Those of the whole raster.
    cells: Vec<f32>,
    rows: Range<u32>,
    cols: Range<u32>,
    complete: [Range<u32>; 2],
    /// Cells of the window that are complete outside of that block.
    also: Vec<Cell>,
    /// Cells that are known though the window does not have them.
    beside: Vec<(Cell, f32)>,
}

impl RasterView for Window {
    fn bands(&self) -> usize {
        1
    }

    fn cell(&self, x: f64, y: f64) -> Option<Cell> {
        let col = ((x - self.origin[0]) / self.side[0]).floor();
        let row = ((self.origin[1] - y) / self.side[1]).floor();
        let [nrows, ncols] = self.size.map(f64::from);
        let is_in = (0.0..nrows).contains(&row) && (0.0..ncols).contains(&col);
        is_in.then_some(Cell {
            row: row as u32,
            col: col as u32,
        })
    }

    fn value(&self, _: usize, cell: Cell) -> Option<f32> {
        if let Some((_, value)) = self.beside.iter().find(|(of, _)| *of == cell) {
            return Some(*value);
        }
        let is_in = self.rows.contains(&cell.row) && self.cols.contains(&cell.col);
        let value = is_in.then(|| self.cells[(cell.row * self.size[1] + cell.col) as usize])?;
        (value != NODATA && !value.is_nan()).then_some(value)
    }

    fn centre(&self, cell: Cell) -> [f64; 2] {
        [
            self.origin[0] + (f64::from(cell.col) + 0.5) * self.side[0],
            self.origin[1] - (f64::from(cell.row) + 0.5) * self.side[1],
        ]
    }

    fn raster_size(&self) -> [u32; 2] {
        self.size
    }

    fn rows(&self) -> Range<u32> {
        self.rows.clone()
    }

    fn cols(&self) -> Range<u32> {
        self.cols.clone()
    }

    fn complete(&self) -> [Range<u32>; 2] {
        self.complete.clone()
    }

    fn is_complete(&self, cell: Cell) -> bool {
        let [rows, cols] = &self.complete;
        (rows.contains(&cell.row) && cols.contains(&cell.col)) || self.also.contains(&cell)
    }
}

/// All cells of a raster of cells of side 1, its south-west corner at 0.
fn whole(size: [u32; 2], cells: Vec<f32>) -> Window {
    Window {
        origin: [0.0, f64::from(size[0])],
        side: [1.0; 2],
        size,
        cells,
        rows: 0..size[0],
        cols: 0..size[1],
        complete: [0..size[0], 0..size[1]],
        also: Vec::new(),
        beside: Vec::new(),
    }
}

/// A part of a range, of which each side is often the end of it.
fn part(random: &mut Random, of: &Range<u32>) -> Range<u32> {
    let mut less = || random.below(9).saturating_sub(5);
    let start = (of.start + less()).min(of.end);
    start..of.end.saturating_sub(less()).max(start)
}

/// Every cell looked at, by the rules as the specification has them.
fn plainly(of: &Window, bilinear: bool, [x, y]: [f64; 2]) -> Option<f64> {
    let all = (0..of.size[0]).flat_map(|row| (0..of.size[1]).map(move |col| Cell { row, col }));
    let known: Vec<([f64; 2], f64)> = all
        .filter_map(|cell| Some((of.centre(cell), f64::from(of.value(0, cell)?))))
        .collect();
    let own = of.cell(x, y);
    let mut found = None;
    // Also beside the raster, which is like a cell without data.
    if bilinear {
        let (mut sum, mut weights) = (0.0, 0.0);
        for (centre, value) in &known {
            let away = [
                (centre[0] - x).abs() / of.side[0],
                (centre[1] - y).abs() / of.side[1],
            ];
            if away[0] < 1.0 && away[1] < 1.0 {
                let weight = (1.0 - away[0]) * (1.0 - away[1]);
                sum += weight * value;
                weights += weight;
            }
        }
        found = (weights > 0.0).then(|| f64::from((sum / weights) as f32));
    } else if let Some(own) = own {
        found = of.value(0, own).map(f64::from);
    }
    // An infinity between centres makes no value.
    found.filter(|value| value.is_finite()).or_else(|| {
        let finite = known.iter().filter(|(_, value)| value.is_finite());
        let all = finite.map(|&(c, value)| {
            let squared = (c[0] - x) * (c[0] - x) + (c[1] - y) * (c[1] - y);
            ([squared, c[0], c[1]], value)
        });
        let nearest = all.min_by(|(a, _), (b, _)| a.partial_cmp(b).unwrap());
        nearest.map(|(_, value)| value)
    })
}

/// Rasters with few and with many values. The sides are powers of two, so that every
/// weight and every distance is exact.
fn random_raster(random: &mut Random) -> Window {
    let size = [1 + random.below(12), 1 + random.below(12)];
    let share = [1, 10, 50, 95, 100][random.below(5) as usize];
    let count = (size[0] * size[1]) as usize;
    let cells = (0..count).map(|_| match random.below(100) < share {
        true => random.below(4096) as f32 * 0.25 - 100.0,
        false if random.below(4) == 0 => f32::NAN,
        false if random.below(8) == 0 => f32::INFINITY,
        false if random.below(8) == 0 => f32::NEG_INFINITY,
        false => NODATA,
    });
    let cells = cells.collect();
    Window {
        origin: [f64::from(random.below(100)) - 50.0, 7.5],
        side: [[1.0, 1.0], [2.0, 2.0], [0.5, 2.0], [4.0, 1.0]][random.below(4) as usize],
        ..whole(size, cells)
    }
}

/// A place on a line, on a centre or between them, sometimes beside the raster.
fn random_place(random: &mut Random, of: &Window) -> [f64; 2] {
    let mut at = |axis: usize, cells: u32| {
        let eighths = random.below(8 * (cells + 4));
        (f64::from(eighths) / 8.0 - 2.0) * of.side[axis]
    };
    let (x, y) = (at(0, of.size[1]), at(1, of.size[0]));
    [of.origin[0] + x, of.origin[1] - y]
}

#[test]
fn a_whole_raster_gives_what_looking_at_every_cell_gives() {
    let mut random = Random(1);
    let (mut none, mut some) = (0, 0);
    for _ in 0..1500 {
        let raster = random_raster(&mut random);
        let bilinear = random.below(2) == 0;
        let lookup = Lookup::new(&raster, bilinear);
        for _ in 0..20 {
            let place = random_place(&mut random, &raster);
            let found = lookup.at(place[0], place[1]);
            let expected = plainly(&raster, bilinear, place);
            assert_eq!(found.value, expected, "{bilinear} {place:?}");
            // The whole is known.
            assert!(found.is_sure);
            *if expected.is_some() {
                &mut some
            } else {
                &mut none
            } += 1;
        }
    }
    assert!(some > 20_000 && none > 500, "{some} {none}");
}

/// What a chunk is sure of, the whole raster says, whatever the cells hold that it lacks or
/// has with a part of their points alone (ST-11, D331).
#[test]
fn what_is_sure_is_what_the_whole_says() {
    let mut random = Random(2);
    let (mut sure, mut wrong, mut unsure) = ([0; 2], 0, 0);
    for _ in 0..1500 {
        let all = random_raster(&mut random);
        let (rows, cols) = (part(&mut random, &all.rows), part(&mut random, &all.cols));
        let complete = [part(&mut random, &rows), part(&mut random, &cols)];
        let mut of_chunk = Window {
            rows,
            cols,
            complete,
            ..all.clone()
        };
        for row in 0..all.size[0] {
            for col in 0..all.size[1] {
                let cell = Cell { row, col };
                let is_in = of_chunk.rows.contains(&row) && of_chunk.cols.contains(&col);
                if is_in && random.below(3) == 0 {
                    of_chunk.also.push(cell);
                }
                if !of_chunk.is_complete(cell) {
                    let other = [NODATA, 5000.0, f32::INFINITY][random.below(3) as usize];
                    of_chunk.cells[(row * all.size[1] + col) as usize] = other;
                }
            }
        }
        for bilinear in [false, true] {
            let lookup = Lookup::new(&of_chunk, bilinear);
            for _ in 0..10 {
                let place = random_place(&mut random, &all);
                let found = lookup.at(place[0], place[1]);
                let expected = plainly(&all, bilinear, place);
                if found.is_sure {
                    assert_eq!(found.value, expected, "{bilinear} {place:?}");
                    sure[usize::from(found.value.is_some())] += 1;
                } else {
                    unsure += 1;
                    wrong += usize::from(found.value != expected);
                }
            }
        }
    }
    println!("{sure:?} sure, {unsure} not, {wrong} of them others");
    assert!(sure[0] > 100 && sure[1] > 3_000, "{sure:?}");
    assert!(wrong > 5_000 && unsure < 3 * wrong, "{unsure} {wrong}");
}

/// A circle has complete cells that no block of them holds: a point whose cells all are is
/// sure, one whose nearest cell must be looked for is not.
#[test]
fn a_complete_cell_outside_of_the_block_is_sure() {
    let mut raster = whole([2, 2], vec![1.0, 2.0, 3.0, NODATA]);
    raster.complete = [0..1, 0..1];
    raster.also = vec![Cell { row: 0, col: 1 }];
    let at = |raster: &Window, bilinear, x, y| {
        let found = Lookup::new(raster, bilinear).at(x, y);
        (found.value, found.is_sure)
    };
    assert_eq!(at(&raster, false, 1.5, 1.5), (Some(2.0), true));
    assert_eq!(at(&raster, true, 1.0, 1.5), (Some(1.5), true));
    assert_eq!(at(&raster, false, 0.5, 0.5), (Some(3.0), false));
    assert_eq!(at(&raster, true, 0.5, 1.0), (Some(2.0), false));
    raster.also.push(Cell { row: 1, col: 1 });
    assert!(!at(&raster, false, 1.5, 0.5).1);
}

/// The nearest cell is sure as long as every incomplete one has its centre farther away,
/// although the circle through the nearest centre crosses into it; as near is not enough.
#[test]
fn a_nearer_centre_must_be_unknown_to_leave_a_point_unsure() {
    let mut raster = whole([1, 4], vec![1.0, NODATA, NODATA, NODATA]);
    raster.complete = [0..1, 0..3];
    // From 1.9 the centre at 0.5 is 1.4 away, the line at 3 is 1.1, the centre behind it 1.6.
    for (x, is_sure) in [(1.4, true), (1.9, true), (2.0, false), (2.1, false)] {
        let found = Lookup::new(&raster, false).at(x, 0.5);
        assert_eq!((found.value, found.is_sure), (Some(1.0), is_sure), "{x}");
    }
    let mut raster = whole([4, 1], vec![1.0, NODATA, NODATA, NODATA]);
    raster.complete = [0..3, 0..1];
    for (y, is_sure) in [(2.6, true), (2.1, true), (2.0, false), (1.9, false)] {
        assert_eq!(
            Lookup::new(&raster, false).at(0.5, y).is_sure,
            is_sure,
            "{y}"
        );
    }
}

/// D287: of cells equally near, the one of the smaller x, then of the smaller y.
#[test]
fn of_equally_near_cells_the_first_in_x_then_y_counts() {
    // A ring around a cell without data, each value its place.
    let cells = (0..9).map(|i| if i == 4 { NODATA } else { i as f32 });
    let mut raster = whole([3, 3], cells.collect());
    // The west, then of the two of the same x the south, the north, then the east.
    for value in [3, 7, 1, 5] {
        let found = Lookup::new(&raster, false).at(1.5, 1.5);
        assert_eq!(found.value, Some(f64::from(value)));
        raster.cells[value as usize] = NODATA;
    }
}

/// D346: a cell of a file beside the window that is known all the same.
#[test]
fn a_known_cell_beside_the_window_counts_and_is_sure() {
    let mut raster = whole([1, 6], vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
    raster.cols = 0..2;
    raster.complete = [0..1, 0..2];
    raster.beside = vec![(Cell { row: 0, col: 3 }, 40.0)];
    let lookup = Lookup::new(&raster, false);
    let of = |value, is_sure| Found {
        value: Some(value),
        is_sure,
    };
    assert_eq!(lookup.at(1.5, 0.5), of(1.0, true));
    assert_eq!(lookup.at(3.5, 0.5), of(40.0, true));
    // Nothing is known of the next cell, which can have a value.
    assert_eq!(lookup.at(4.5, 0.5), of(1.0, false));
    assert_eq!(lookup.at(-3.0, 0.5).value, Some(0.0));
    // The known one is nearer than those of the window, though not surely the nearest.
    assert_eq!(lookup.at(4.4, 0.5), of(40.0, false));
    // Also when the window has no value.
    raster.cells[..2].fill(NODATA);
    let lookup = Lookup::new(&raster, false);
    assert!(lookup.has_no_value());
    assert_eq!(lookup.at(4.4, 0.5), of(40.0, false));
}

/// Of several known cells beside the window the nearest counts that is finite, of equally
/// near ones that of the smaller x.
#[test]
fn of_known_cells_beside_the_window_the_nearest_finite_one_counts() {
    let mut raster = whole([2, 6], vec![1.0; 12]);
    raster.cols = 0..1;
    raster.complete = [0..2, 0..1];
    let cell = |row, col| Cell { row, col };
    // The place is in the cell of row 0 and column 3, which has no data.
    raster.beside = vec![(cell(0, 4), 40.0), (cell(1, 3), 30.0), (cell(1, 4), 50.0)];
    let at = |raster: &Window, x, y| Lookup::new(raster, false).at(x, y).value;
    assert_eq!(at(&raster, 3.8, 1.3), Some(40.0));
    assert_eq!(at(&raster, 3.75, 1.25), Some(30.0));
    raster.beside[0].1 = f32::INFINITY;
    assert_eq!(at(&raster, 3.8, 1.3), Some(30.0));
}

/// An infinity between centres makes a point take the nearest cell. When it is of a cell
/// that lacks points, another value could stand there: the point is not sure, however
/// near the cell is that it takes.
#[test]
fn an_infinity_that_may_go_leaves_a_point_unsure() {
    for side in [[1.0, 1.0], [4.0, 0.25]] {
        let mut raster = whole([1, 2], vec![1.0, f32::INFINITY]);
        raster.side = side;
        let place = [0.75 * side[0], 1.0 - 0.5 * side[1]];
        for (complete, is_sure) in [(2, true), (1, false)] {
            raster.complete = [0..1, 0..complete];
            let value = Some(1.0);
            let found = Lookup::new(&raster, true).at(place[0], place[1]);
            assert_eq!(found, Found { value, is_sure }, "{side:?}");
        }
        // On the line of the centres of its column the other has no weight.
        let found = Lookup::new(&raster, true).at(0.5 * side[0], place[1]);
        assert_eq!(
            found,
            Found {
                value: Some(1.0),
                is_sure: true
            }
        );
    }
}

/// Coordinates of 10⁷ and cells whose side is no binary fraction.
#[test]
fn large_coordinates_keep_the_weights() {
    let mut raster = whole([2, 2], vec![10.0, 20.0, 30.0, 40.0]);
    raster.origin = [9_999_990.3, 9_999_990.3];
    raster.side = [0.1, 0.1];
    let lookup = Lookup::new(&raster, true);
    let [x, y] = raster.centre(Cell { row: 0, col: 0 });
    assert_eq!(lookup.at(x, y).value, Some(10.0));
    let between = lookup.at(x + 0.05, y - 0.05).value.unwrap();
    assert!((between - 25.0).abs() < 1e-5, "{between}");
}

/// Large and odd windows, and few cells with a value in them.
#[test]
fn few_values_in_a_large_window_are_found() {
    let mut random = Random(4);
    for size in [[1, 1], [1, 300], [257, 1], [129, 255], [128, 64]] {
        let mut raster = whole(size, vec![NODATA; (size[0] * size[1]) as usize]);
        assert_eq!(Lookup::new(&raster, false).at(0.5, 0.5).value, None);
        for value in 0..6 {
            let at = random.below(size[0] * size[1]) as usize;
            raster.cells[at] = value as f32;
            let lookup = Lookup::new(&raster, false);
            for _ in 0..10 {
                let place = random_place(&mut random, &raster);
                let found = lookup.at(place[0], place[1]).value;
                assert_eq!(found, plainly(&raster, false, place), "{size:?} {place:?}");
            }
        }
    }
}

/// Prints the time for points far from the few cells with a value.
#[test]
#[ignore = "a measurement"]
fn the_time_of_points_far_from_every_value() {
    let mut cells = vec![NODATA; 16_000_000];
    for (values, step) in [("a corner", 16_000_000), ("a column", 4000), ("all", 1)] {
        cells.iter_mut().step_by(step).for_each(|cell| *cell = 1.0);
        let raster = whole([4000, 4000], cells.clone());
        let start = std::time::Instant::now();
        let lookup = Lookup::new(&raster, true);
        let built = start.elapsed();
        let mut random = Random(3);
        let start = std::time::Instant::now();
        let place = |random: &mut Random| f64::from(random.below(4_000_000)) / 1000.0;
        let sum: f64 = (0..100_000)
            .filter_map(|_| lookup.at(place(&mut random), place(&mut random)).value)
            .sum();
        let took = start.elapsed();
        println!("{values}: built in {built:?}, 100,000 points in {took:?} ({sum})");
    }
}
