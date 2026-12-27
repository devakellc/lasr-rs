//! Tests of the integer cell path (DM-16): the grids of the table
//! `p05-grids` of `docs/benchmarks.md` and of the phase 0 unit tests
//! (`spikes/src/bin/layout.rs`), offsets far from the data, the refusals
//! with their reasons, and random grids. On every accepted grid the integer
//! cell must be lasR's cell on random points and on every kind of line and
//! edge.

use super::*;
use crate::grid::BoundingBox;

/// The header bounds of the 45-million-point benchmark tile of phase 0
/// (`USGS_LPC_CA_NorthCoastRanges_B23_502378.laz`).
const TILE_MIN: [f64; 2] = [502_500.01, 4_378_000.0];
const TILE_MAX: [f64; 2] = [503_500.0, 4_378_999.99];

/// The resolutions of the table `p05-grids`.
const RESOLUTIONS: [f64; 32] = [
    0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.125, 0.15, 0.2, 0.25, 0.3, 0.333, 0.35, 0.4, 0.45, 0.5,
    0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.9, 1.0, 1.5, 2.0, 2.5, 3.0, 5.0, 7.0, 10.0, 20.0,
];

fn scaling(scale: f64, offset: f64) -> Scaling {
    Scaling::new(scale, offset).unwrap()
}

fn aligned(min: [f64; 2], max: [f64; 2], res: f64) -> Grid {
    let bbox = BoundingBox::new(min[0], min[1], max[0], max[1]).unwrap();
    Grid::aligned(&bbox, res).unwrap()
}

/// A xorshift generator, so that the points are the same on every run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A whole number in `low..=high`.
    fn between(&mut self, low: i64, high: i64) -> i64 {
        low + (self.next() % (high - low + 1) as u64) as i64
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Stored coordinates to check a grid with, on one axis: on, just before
/// and just after each outer edge, the lines next to it, and lines in the
/// middle.
fn lines(low: i32, high: i32, k: u32, cells: u32, from_low: bool) -> Vec<i32> {
    let (k, cells) = (i64::from(k), i64::from(cells));
    let mut out = Vec::new();
    for m in [0, 1, 2, cells / 2, cells - 2, cells - 1, cells] {
        let line = if from_low {
            i64::from(low) + m * k
        } else {
            i64::from(high) - m * k
        };
        out.extend(
            [line - 1, line, line + 1]
                .into_iter()
                .filter_map(|v| i32::try_from(v).ok()),
        );
    }
    out
}

/// Checks the integer cell against lasR's formula on every pair of the
/// coordinates of [`lines`] and on `random` points drawn from two cells
/// outside to two cells inside the grid. Returns the number of points
/// checked strictly inside the grid on a cell line, so that a caller can
/// see that lines were reached.
fn check(ig: &IntegerGrid, random: usize, seed: u64) -> usize {
    let g = ig.grid();
    let [west, south, east, north] = ig.stored_edges();
    let k = ig.cell_units();
    let xs = lines(west, east, k, g.ncols(), true);
    let ys = lines(south, north, k, g.nrows(), false);
    let mut points = Vec::new();
    for &x in &xs {
        for &y in &ys {
            points.push((x, y));
        }
    }
    let mut rng = Random(seed | 1);
    let span = 2 * i64::from(k);
    let clamp = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    for _ in 0..random {
        let x = rng.between(i64::from(west) - span, i64::from(east) + span);
        let y = rng.between(i64::from(south) - span, i64::from(north) + span);
        points.push((clamp(x), clamp(y)));
    }
    let mut on_lines = 0;
    for (x, y) in points {
        let lasr = g.cell(ig.x.coordinate(x), ig.y.coordinate(y));
        assert_eq!(
            ig.cell(x, y),
            lasr,
            "stored ({x}, {y}), grid {g:?}, scalings {:?} {:?}",
            ig.x,
            ig.y
        );
        if let Some(cell) = ig.inner_cell(x, y) {
            let on_line = x.abs_diff(west) % k == 0 || north.abs_diff(y) % k == 0;
            on_lines += usize::from(on_line);
            // A point on a vertical line is in the column east of it, on a
            // horizontal line in the row south of it.
            if x.abs_diff(west) % k == 0 {
                assert_eq!(cell.col, x.abs_diff(west) / k);
            }
            if north.abs_diff(y) % k == 0 {
                assert_eq!(cell.row, north.abs_diff(y) / k);
            }
        }
    }
    on_lines
}

/// The phase 0 test of an edge (`spikes/src/bin/layout.rs`): within 4 ulps
/// of the edge from `fl(o + fl(s × n))`.
fn phase0_edge_test(edge: f64, s: Scaling) -> bool {
    let ulp = |v: f64| f64::from_bits(v.abs().to_bits() + 1) - v.abs();
    let n = ((edge - s.offset()) / s.scale()).round();
    (edge - s.value(n)).abs() <= 4.0 * ulp(edge)
}

#[test]
#[cfg_attr(miri, ignore = "slow under Miri")]
fn the_table_p05_grids() {
    // docs/benchmarks.md, table p05-grids: the tile's bounds, three scales,
    // three offsets: 0, the minimum of the data, and a typed decimal.
    let all: Vec<String> = RESOLUTIONS.iter().map(|r| r.to_string()).collect();
    let all_but = |refused: &[&str]| -> Vec<String> {
        all.iter()
            .filter(|r| !refused.contains(&r.as_str()))
            .cloned()
            .collect()
    };
    let not_whole = ["0.001", "0.005", "0.025", "0.125", "0.333"];
    let offsets = [
        ("zero", [0.0, 0.0]),
        ("data-minimum", TILE_MIN),
        ("typed-decimal", [502_500.01, 4_378_000.01]),
    ];
    let mut checked = 0;
    for scale in [0.01, 0.001, 0.0001] {
        for (label, offset) in offsets {
            let mut accepted = Vec::new();
            let mut refused = Vec::new();
            for (i, &res) in RESOLUTIONS.iter().enumerate() {
                let g = aligned(TILE_MIN, TILE_MAX, res);
                match IntegerGrid::new(&g, scaling(scale, offset[0]), scaling(scale, offset[1])) {
                    Ok(ig) => {
                        checked += check(&ig, 2_000, i as u64 + 1);
                        accepted.push(res.to_string());
                    }
                    Err(why) => refused.push((res.to_string(), why)),
                }
            }
            let (expect_accepted, expect_refused): (Vec<String>, Vec<(String, Refusal)>) =
                match (scale, label) {
                    (0.01, _) => (
                        all_but(&not_whole),
                        not_whole
                            .iter()
                            .map(|r| (r.to_string(), Refusal::NotWholeUnits))
                            .collect(),
                    ),
                    (_, "zero") => (
                        vec![],
                        all.iter()
                            .map(|r| (r.clone(), Refusal::EdgeOutOfRange))
                            .collect(),
                    ),
                    _ => (
                        all_but(&["0.001"]),
                        vec![("0.001".to_string(), Refusal::ErrorBound)],
                    ),
                };
            assert_eq!(accepted, expect_accepted, "scale {scale}, offset {label}");
            assert_eq!(refused, expect_refused, "scale {scale}, offset {label}");
        }
    }
    assert!(checked > 10_000, "{checked} points on lines");
}

#[test]
#[cfg_attr(miri, ignore = "slow under Miri")]
fn the_resolutions_of_the_phase_0_unit_tests() {
    // spikes/src/bin/layout.rs, typical_resolutions_take_the_integer_path:
    // at scale 0.001 with offset 0 the tile's Y does not fit in i32, so
    // that case uses its X range on both axes.
    const TYPICAL: [f64; 24] = [
        0.1, 0.15, 0.3, 0.35, 0.4, 0.45, 0.55, 0.6, 0.65, 0.7, 0.9, 0.2, 0.25, 0.5, 0.75, 0.8, 1.0,
        1.5, 2.0, 2.5, 3.0, 5.0, 7.0, 10.0,
    ];
    let square = ([502_500.01, 502_500.0], [503_500.0, 503_499.99]);
    for s in [0.01, 0.001] {
        for (name, offset) in [
            ("zero", [0.0, 0.0]),
            ("data minimum", [502_500.01, 4_378_000.0]),
            ("typed decimal", [502_500.01, 4_378_000.01]),
        ] {
            let (min, max) = if s == 0.001 && name == "zero" {
                square
            } else {
                (TILE_MIN, TILE_MAX)
            };
            for (i, &res) in TYPICAL.iter().enumerate() {
                let g = aligned(min, max, res);
                let ig = IntegerGrid::new(&g, scaling(s, offset[0]), scaling(s, offset[1]))
                    .unwrap_or_else(|why| panic!("scale {s}, {name}, {res} m: {why:?}"));
                assert!(check(&ig, 3_000, i as u64 + 7) > 0);
            }
        }
    }
}

#[test]
#[cfg_attr(miri, ignore = "slow under Miri")]
fn offsets_far_from_the_data_are_accepted() {
    // The phase 0 program refused some of these grids, 0.1 m and 0.7 m cells
    // at scale 0.01 among them: its edge test scaled with the edge. The
    // bound scales with the offset, and accepts them all.
    let mut refused_by_phase0 = Vec::new();
    let cases = [
        (0.01, [9e6, 9e6]),
        (0.01, [-9e6, -9e6]),
        (0.01, [9e6, -1.5e7]),
        (0.01, [5e6, 5e6]),
        (0.01, [2e7, 2e7]),
        (0.001, [2.6e6, 6.3e6]),
        (0.001, [-1.6e6, 2.4e6]),
    ];
    for (s, offset) in cases {
        let (xs, ys) = (scaling(s, offset[0]), scaling(s, offset[1]));
        for (i, res) in [0.1, 0.25, 0.5, 0.7, 1.0, 2.0, 5.0, 7.0, 20.0]
            .into_iter()
            .enumerate()
        {
            let g = aligned(TILE_MIN, TILE_MAX, res);
            let phase0 = phase0_edge_test(g.xmin(), xs)
                && phase0_edge_test(g.xmax(), xs)
                && phase0_edge_test(g.ymin(), ys)
                && phase0_edge_test(g.ymax(), ys);
            if !phase0 {
                refused_by_phase0.push((s, offset[0], res));
            }
            let ig = IntegerGrid::new(&g, xs, ys)
                .unwrap_or_else(|why| panic!("scale {s}, offset {offset:?}, {res} m: {why:?}"));
            assert!(check(&ig, 3_000, 100 + i as u64) > 0);
        }
        // Finer cells: accepted or not as the bound says, and right when
        // accepted.
        for res in [0.01, 0.02, 0.05] {
            let g = aligned(TILE_MIN, TILE_MAX, res);
            match IntegerGrid::new(&g, xs, ys) {
                Ok(ig) => {
                    check(&ig, 3_000, 7);
                }
                Err(why) => assert_eq!(why, Refusal::ErrorBound, "{res}"),
            }
        }
    }
    for offset in [9e6, -9e6, 5e6, 2e7] {
        for res in [0.1, 0.7] {
            assert!(
                refused_by_phase0.contains(&(0.01, offset, res)),
                "{offset} {res}: {refused_by_phase0:?}"
            );
        }
    }
}

#[test]
#[cfg_attr(miri, ignore = "slow under Miri")]
fn refusals_name_the_condition_that_fails() {
    let g = aligned(TILE_MIN, TILE_MAX, 1.0);
    let centi = scaling(0.01, 0.0);
    // 1: the scales.
    assert_eq!(
        IntegerGrid::new(&g, centi, scaling(0.001, 0.0)),
        Err(Refusal::Scales)
    );
    assert_eq!(
        IntegerGrid::new(&g, scaling(-0.01, 0.0), scaling(-0.01, 0.0)),
        Err(Refusal::Scales)
    );
    // 2: a resolution below half a unit, above 500,000 units, or not a whole
    // number of units.
    for (res, s) in [(0.004, 0.01), (6000.0, 0.01), (0.125, 0.01), (0.015, 0.01)] {
        let g = aligned(TILE_MIN, TILE_MAX, res);
        let sc = scaling(s, 0.0);
        assert_eq!(
            IntegerGrid::new(&g, sc, sc),
            Err(Refusal::NotWholeUnits),
            "{res}"
        );
    }
    // 500,000 units is the largest cell.
    let g5k = aligned(TILE_MIN, TILE_MAX, 5000.0);
    assert_eq!(
        IntegerGrid::new(&g5k, centi, centi).unwrap().cell_units(),
        500_000
    );
    // 3: edges that no i32 reaches: 4,378,000 m is 4.378e9 mm.
    let milli = scaling(0.001, 0.0);
    assert_eq!(
        IntegerGrid::new(&g, milli, milli),
        Err(Refusal::EdgeOutOfRange)
    );
    // 4: an offset half a unit off the lines of the grid.
    let half = scaling(0.01, 0.005);
    assert_eq!(
        IntegerGrid::new(&g, half, half),
        Err(Refusal::EdgeNotOnUnit)
    );
    // 5: cells too small for the size of the coordinates: the rounding of
    // lasR's arithmetic alone, 2u(D + M) / res, exceeds the bound.
    let fine = aligned(TILE_MIN, [502_510.0, 4_378_010.0], 0.001);
    let near = (scaling(0.001, 500_000.0), scaling(0.001, 4_000_000.0));
    assert_eq!(
        IntegerGrid::new(&fine, near.0, near.1),
        Err(Refusal::ErrorBound)
    );
    for refusal in [
        Refusal::Scales,
        Refusal::NotWholeUnits,
        Refusal::EdgeOutOfRange,
        Refusal::EdgeNotOnUnit,
        Refusal::ErrorBound,
    ] {
        assert!(!refusal.to_string().is_empty());
    }
}

#[test]
#[cfg_attr(miri, ignore = "slow under Miri")]
fn a_grid_refused_by_the_bound_is_one_where_the_path_would_be_wrong() {
    // Scale 0.0001 and cells of 0.1 mm (k = 1) or 0.2 mm (k = 2) near
    // y = 4,378,000, offsets next to the data so that the stored values are
    // small: every other condition holds, the bound refuses the grid, and
    // without it some points get another cell than lasR's formula.
    let s = (scaling(0.0001, 502_500.0), scaling(0.0001, 4_378_000.0));
    for res in [0.0001, 0.0002] {
        let g = aligned([502_500.0, 4_378_000.0], [502_500.1, 4_378_000.1], res);
        assert_eq!(IntegerGrid::new(&g, s.0, s.1), Err(Refusal::ErrorBound));
        let unchecked = IntegerGrid::checked(&g, s.0, s.1, false).unwrap();
        assert!(unchecked.error_bound() > MAX_QUOTIENT_ERROR);
        let mut rng = Random(3);
        let [west, south, east, north] = unchecked.stored_edges();
        let wrong = (0..20_000)
            .filter(|_| {
                let x = rng.between(i64::from(west), i64::from(east)) as i32;
                let y = rng.between(i64::from(south), i64::from(north)) as i32;
                unchecked.cell(x, y) != g.cell(s.0.coordinate(x), s.1.coordinate(y))
            })
            .count();
        assert!(wrong > 0, "{res}");
    }
}

#[test]
#[cfg_attr(miri, ignore = "slow under Miri")]
fn random_grids_are_right_whenever_accepted() {
    let mut rng = Random(0x5eed);
    let scales = [0.01, 0.001, 0.0001, 0.005, 0.25, 0.1];
    let resolutions = [
        0.01, 0.02, 0.1, 0.2, 0.3, 0.5, 0.7, 1.0, 1.2, 1.4, 2.0, 2.5, 3.0, 7.0, 10.0,
    ];
    let mut accepted = 0;
    for i in 0..300 {
        let s = scales[(rng.next() % scales.len() as u64) as usize];
        let res = resolutions[(rng.next() % resolutions.len() as u64) as usize];
        // Data anywhere from -1e7 to 1e7; offsets on whole units, at the data
        // or up to 1e6 units away from it.
        let x0 = (rng.unit() - 0.5) * 2e7;
        let y0 = (rng.unit() - 0.5) * 2e7;
        let w = 1.0 + rng.unit() * 500.0 * res;
        let h = 1.0 + rng.unit() * 500.0 * res;
        let away = |rng: &mut Random| ((rng.unit() - 0.5) * 2e6).round() * s;
        let ox = ((x0 / s).round() * s + away(&mut rng)).round();
        let oy = ((y0 / s).round() * s + away(&mut rng)).round();
        let g = aligned([x0, y0], [x0 + w, y0 + h], res);
        let (xs, ys) = (scaling(s, ox), scaling(s, oy));
        if let Ok(ig) = IntegerGrid::new(&g, xs, ys) {
            accepted += 1;
            check(&ig, 500, i);
        }
    }
    assert!(accepted > 100, "{accepted} of 300 accepted");
}
