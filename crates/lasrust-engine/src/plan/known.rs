//! What a chunk knows of the plane: when the points that it did not read could not
//! change what it says of a place (ST-11).

use std::f64::consts::SQRT_2;

use lasrust_algo::Matrix;
use lasrust_core::BoundingBox;
use lasrust_io::las::Region;

use super::boxes::{Edges, edges};
use super::{Chunk, Chunks, Clip};

/// Which shapes in the plane are *covered* for a chunk: the part of them that lies in
/// the box of the catalog lies in the region that the chunk read, its core with the
/// buffer. Nothing is known to lie beyond the box of the catalog, so that a side of the
/// region at or beyond it bounds nothing, and a chunk over the whole catalog covers
/// everything. For a piece of a file that is run alone the box is that of its file (D452).
///
/// The shapes have the coordinates of a stage. Behind matrices that each keep distances
/// in x and y they are taken back to those that were read. Behind any other only
/// everything, or nothing, is covered (D251).
///
/// A shape is grown by √2 steps of the coordinates, by which a point can be moved when
/// it is brought to the scale of the cloud (DM-14), and by as much again for each
/// matrix, which rounds the points. A matrix keeps distances as far as can be told, not
/// exactly: a disc is also grown by a part of its radius for each, and all shapes by
/// what a tilt does to the highest point. What is covered is so surely.
///
/// Earlier stages that judged points by their neighbours were wrong near the edge of the
/// region, by what they had not read: only the region without a strip along the sides
/// that bound it counts (D344).
#[derive(Clone, Debug)]
pub struct Known {
    missing: Missing,
    /// The area beside which the chunk read no points either.
    clip: Option<Clip>,
    moved: Option<Moved>,
    /// How much a shape is grown, in its coordinates.
    by: f64,
    /// How wide the strip along the edge of the region is that does not count, in the
    /// coordinates that were read.
    judged: f64,
}

/// What of the box of the catalog the chunk did not read.
#[derive(Clone, Copy, Debug)]
enum Missing {
    Nothing,
    /// All of these, which can overlap, west, east, south and north of the region;
    /// `None` where it reaches the box of the catalog.
    Strips([Option<Edges>; 4]),
    /// What lies in this box and not in the disc.
    AroundDisc {
        catalog: Edges,
        centre: [f64; 2],
        radius: f64,
    },
    /// All, or what cannot be told.
    Any,
}

/// What matrices that keep distances do to x and y, whatever z, and the way back.
#[derive(Clone, Copy, Debug)]
struct Moved {
    there: Matrix,
    back: Matrix,
    /// By what part of itself a length may have changed, there or back.
    stretched: f64,
}

/// How far from z 0 a point that the chunk did not read may be, in the unit of the
/// coordinates.
const HIGHEST: f64 = 1e5;

/// By what part of itself a length may change under one matrix that keeps distances: the
/// check of a matrix lets its columns differ from those of a turn by 10⁻⁶.
const STRETCHED: f64 = 2e-6;

impl Known {
    /// What a chunk of these chunks knows, for shapes in coordinates that the matrices of
    /// `each`, together `moved`, made of those that were read, and whose steps are at most
    /// `step` long. No point of the chunk was read farther than `highest` from z 0, and
    /// what earlier stages made of the points is right but for a strip as wide as `judged`
    /// along the edge of the region.
    pub(crate) fn new(
        chunks: &Chunks,
        chunk: &Chunk,
        (moved, each): (Option<Matrix>, &[Matrix]),
        step: f64,
        highest: f64,
        judged: f64,
    ) -> Self {
        let mut missing = match chunk.kept() {
            None => Missing::Any,
            Some(region) => Missing::of(&region, &chunks.bounds_of(chunk)),
        };
        let mut by = SQRT_2 * step * (1 + each.len()) as f64;
        let moved = moved.and_then(|there| {
            let [a, b, ..] = there.rows();
            // How far a point is moved besides by its z, which a place does not have.
            by += highest.max(HIGHEST) * a[2].hypot(b[2]) + rounding([a[3], b[3]]);
            let there = Matrix::new([
                a[0], a[1], 0.0, a[3], b[0], b[1], 0.0, b[3], 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0,
                1.0,
            ]);
            // Of each alone: two that pass may be too far off together.
            let keep = each.iter().all(Matrix::keeps_distances);
            let there = there.ok().filter(|_| keep);
            let moved = there.and_then(|there| {
                let back = there.inverse()?;
                // A shear of z, which each may have (D251), and then a tilt stretch x and
                // y by more than either does.
                let product = most(&there).max(most(&back)) - 1.0;
                Some(Moved {
                    there,
                    back,
                    stretched: (STRETCHED * each.len() as f64).max(1.001 * product),
                })
            });
            let is_all = matches!(missing, Missing::Nothing) && chunk.clip().is_none();
            if moved.is_none() && !is_all {
                missing = Missing::Any;
            }
            moved
        });
        Self {
            missing,
            clip: chunk.clip(),
            moved,
            by,
            judged,
        }
    }

    /// What it knows for shapes in the coordinates of another CRS than that which was read:
    /// all, or nothing.
    pub(crate) fn reprojected(chunks: &Chunks, chunk: &Chunk, judged: f64) -> Self {
        let missing = chunk
            .kept()
            .map(|region| Missing::of(&region, &chunks.bounds_of(chunk)));
        let is_all = matches!(missing, Some(Missing::Nothing)) && chunk.clip().is_none();
        Self {
            missing: missing.filter(|_| is_all).unwrap_or(Missing::Any),
            clip: chunk.clip(),
            moved: None,
            by: 0.0,
            judged,
        }
    }

    /// For a chunk that is a run of its own, as each file is with `independent_files` that
    /// was not split: nothing is that it did not read.
    pub(crate) fn everything() -> Self {
        Self {
            missing: Missing::Nothing,
            clip: None,
            moved: None,
            by: 0.0,
            judged: 0.0,
        }
    }

    /// Whether the whole box of the catalog is covered, and so any shape.
    pub fn is_everything(&self) -> bool {
        matches!(self.missing, Missing::Nothing) && self.clip.is_none()
    }

    /// Whether every point that the chunk has is one of all points of the run: not where
    /// an earlier stage may have left some at the edge that it takes out when it sees
    /// more (D344).
    pub fn has_no_other(&self) -> bool {
        self.is_everything() || self.judged == 0.0
    }

    /// Whether a disc is covered.
    pub fn covers_disc(&self, x: f64, y: f64, radius: f64) -> bool {
        if self.is_everything() {
            return true;
        }
        let centre = match &self.moved {
            None => [x, y],
            Some(moved) => {
                let [x, y, _] = moved.back.point([x, y, 0.0]);
                [x, y]
            }
        };
        let stretched = self.moved.map_or(0.0, |moved| moved.stretched);
        let radius = (radius + self.by) * (1.0 + stretched)
            + self.judged
            + rounding(centre)
            + rounding([x, y]);
        if self.clip.as_ref().is_some_and(|c| !c.holds(centre, radius)) {
            return false;
        }
        match &self.missing {
            Missing::Nothing => true,
            Missing::Any => false,
            Missing::Strips(strips) => strips.iter().flatten().all(|strip| {
                // To the nearest place of the strip.
                let [x, y] = nearest(strip, centre);
                (x - centre[0]).hypot(y - centre[1]) > radius
            }),
            Missing::AroundDisc {
                catalog,
                centre: of,
                radius: within,
            } => {
                let away = |[x, y]: [f64; 2]| (x - of[0]).hypot(y - of[1]);
                let is_near = |place: [f64; 2]| away(place) < *within;
                let distance = away(centre);
                if distance + radius < *within {
                    return true;
                }
                if !(distance + radius).is_finite() {
                    return false;
                }
                // The farthest place of what the disc and the box have in common is one
                // of these: a corner of the box, a place of the circle on a side of it,
                // or that of the circle opposite to the centre of the region.
                let [west, south, east, north] = *catalog;
                let is_in = |[x, y]: [f64; 2]| west <= x && x <= east && south <= y && y <= north;
                let corners = corners(catalog).into_iter();
                let mut corners =
                    corners.filter(|[x, y]| (x - centre[0]).hypot(y - centre[1]) <= radius);
                let crossed = |line: f64, k: usize| {
                    let across = line - centre[k];
                    let along = (radius * radius - across * across).sqrt();
                    [-along, along].map(|along| {
                        let mut place = [line; 2];
                        place[1 - k] = centre[1 - k] + along;
                        place
                    })
                };
                let sides = [(west, 0), (east, 0), (south, 1), (north, 1)];
                let mut crossings = sides.into_iter().flat_map(|(line, k)| crossed(line, k));
                let opposite = if distance > 0.0 {
                    let part = radius / distance;
                    [0, 1].map(|k| centre[k] + (centre[k] - of[k]) * part)
                } else {
                    // Any place of the circle is as far: this one is outside the region.
                    return false;
                };
                corners.all(is_near)
                    // One that does not cross gives no number, and is in no box.
                    && crossings.all(|place| !is_in(place) || is_near(place))
                    && (!is_in(opposite) || is_near(opposite))
            }
        }
    }

    /// Whether the half plane on the left of the way from one place to another is
    /// covered.
    pub fn covers_left(&self, [from, to]: [[f64; 2]; 2]) -> bool {
        if self.is_everything() {
            return true;
        }
        if self.clip.is_some() {
            // There can be points on either side of an area.
            return false;
        }
        let along = [to[0] - from[0], to[1] - from[1]];
        let length = along[0].hypot(along[1]);
        let stretched = self.moved.map_or(0.0, |moved| moved.stretched);
        let by = self.by + self.judged * (1.0 + stretched);
        // How far a place that was read lies to the left.
        let left = |place: [f64; 2]| {
            let [x, y] = match &self.moved {
                None => place,
                Some(moved) => {
                    let [x, y, _] = moved.there.point([place[0], place[1], 0.0]);
                    [x, y]
                }
            };
            let across = along[0] * (y - from[1]) - along[1] * (x - from[0]);
            across / length + by + rounding(from) + rounding([x, y])
        };
        match &self.missing {
            Missing::Nothing => true,
            Missing::Any => false,
            Missing::Strips(strips) => {
                let mut strips = strips.iter().flatten();
                strips.all(|strip| corners(strip).into_iter().all(|corner| left(corner) < 0.0))
            }
            Missing::AroundDisc {
                catalog,
                centre,
                radius,
            } => {
                let corners = corners(catalog);
                let is_near = |[x, y]: [f64; 2]| (x - centre[0]).hypot(y - centre[1]) < *radius;
                // The corners of what the half plane and the box have in common.
                (0..4).all(|k| {
                    let (a, b) = (corners[k], corners[(k + 1) % 4]);
                    let (of_a, of_b) = (left(a), left(b));
                    let is_corner_near = of_a < 0.0 || is_near(a);
                    let is_crossed = (of_a < 0.0) != (of_b < 0.0);
                    is_corner_near
                        && (!is_crossed || {
                            let part = of_a / (of_a - of_b);
                            is_near([0, 1].map(|k| a[k] + (b[k] - a[k]) * part))
                        })
                }) && length > 0.0
            }
        }
    }
}

impl Missing {
    fn of(region: &Region, catalog: &BoundingBox) -> Self {
        let catalog = edges(catalog);
        match *region {
            Region::Rectangle(region) => {
                let [west, south, east, north] = catalog;
                let read = edges(&region);
                let strips = [
                    (read[0] > west).then(|| [west, south, read[0].min(east), north]),
                    (read[2] < east).then(|| [read[2].max(west), south, east, north]),
                    (read[1] > south).then(|| [west, south, east, read[1].min(north)]),
                    (read[3] < north).then(|| [west, read[3].max(south), east, north]),
                ];
                match strips.iter().any(Option::is_some) {
                    true => Self::Strips(strips),
                    false => Self::Nothing,
                }
            }
            Region::Circle { x, y, radius } => {
                let is_in = |[a, b]: [f64; 2]| (a - x).hypot(b - y) < radius;
                match corners(&catalog).into_iter().all(is_in) {
                    true => Self::Nothing,
                    false => Self::AroundDisc {
                        catalog,
                        centre: [x, y],
                        radius,
                    },
                }
            }
        }
    }
}

/// How many times as long a length in x and y is at most once it is moved: the larger
/// singular value.
fn most(matrix: &Matrix) -> f64 {
    let [a, b, ..] = matrix.rows();
    let squares = a[0] * a[0] + a[1] * a[1] + b[0] * b[0] + b[1] * b[1];
    let area = a[0] * b[1] - a[1] * b[0];
    let apart = (squares * squares - 4.0 * area * area).max(0.0).sqrt();
    f64::midpoint(squares, apart).sqrt()
}

/// Clockwise from the south-west.
fn corners(&[west, south, east, north]: &Edges) -> [[f64; 2]; 4] {
    [[west, south], [west, north], [east, north], [east, south]]
}

/// The place of a box that is nearest to one.
fn nearest(&[west, south, east, north]: &Edges, [x, y]: [f64; 2]) -> [f64; 2] {
    [x.max(west).min(east), y.max(south).min(north)]
}

/// More than what the few operations here may be wrong by, near such coordinates.
fn rounding([x, y]: [f64; 2]) -> f64 {
    16.0 * f64::EPSILON * (x.abs() + y.abs())
}

#[cfg(test)]
mod tests {
    use lasrust_algo::Matrix;

    use super::super::random::Random;
    use super::super::{Buffer, Cutting, Source};
    use super::*;
    use crate::pipeline::Query;

    fn bounds([west, south, east, north]: Edges) -> BoundingBox {
        BoundingBox::new(west, south, east, north).unwrap()
    }

    fn chunks(boxes: &[Edges], chunk: f64, queries: &[Query], buffer: f64) -> Chunks {
        let source = |&b: &Edges| Source {
            stem: "s".into(),
            bounds: bounds(b),
        };
        let cutting = Cutting {
            chunk,
            queries,
            noprocess: None,
            buffer: Buffer::new(buffer, []).unwrap(),
        };
        Chunks::new(boxes.iter().map(source).collect(), &cutting).unwrap()
    }

    /// Turned by an angle, mirrored or not, and moved.
    fn turned(angle: f64, mirror: bool, by: [f64; 2]) -> Matrix {
        let (s, c) = angle.sin_cos();
        let m = if mirror { -1.0 } else { 1.0 };
        let rows = [
            [c * m, -s, 0.0, by[0]],
            [s * m, c, 0.0, by[1]],
            [0.0, 0.0, 1.0, 3.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let numbers: Vec<f64> = rows.into_iter().flatten().collect();
        Matrix::new(numbers.try_into().unwrap()).unwrap()
    }

    /// The word of the definition, by a lattice of places in the box of the catalog: no
    /// shape that is covered holds one that the chunk did not read, also behind a turn,
    /// and one that is not covered comes near such a place, within its own growth and a
    /// step of the lattice.
    #[test]
    fn covered_is_what_holds_no_place_that_was_not_read() {
        const SIDE: usize = 40;
        let mut r = Random::new(23);
        let mut unit = move || r.unit();
        let catalog = [100.0, 200.0, 180.0, 260.0];
        let spacing = 80.0 / SIDE as f64;
        let boxes = [[100.0, 200.0, 150.0, 260.0], [140.0, 210.0, 180.0, 240.0]];
        let mut seen = [[0; 2]; 2];
        let rounds = if cfg!(miri) { 2 } else { 240 };
        for round in 0..rounds {
            let circle = Query::Circle {
                x: 90.0 + 100.0 * unit(),
                y: 190.0 + 80.0 * unit(),
                radius: 5.0 + 50.0 * unit(),
            };
            let area = [110.0 + 20.0 * unit(), 205.0, 160.0, 215.0 + 40.0 * unit()];
            let buffer = 12.0 * unit();
            let all = match round % 4 {
                0 => chunks(&boxes, 0.0, &[], buffer),
                1 => chunks(&boxes, 35.0, &[], buffer),
                2 => chunks(&boxes, 0.0, &[Query::Rectangle(bounds(area))], buffer),
                _ => chunks(&boxes, 0.0, &[circle], buffer),
            };
            assert_eq!(edges(&all.bounds()), catalog);
            let matrix = (round % 3 > 0)
                .then(|| turned(7.0 * unit(), round % 3 == 2, [1e5 * unit(), 1e5 * unit()]));
            for chunk in all.iter() {
                let step = 0.01;
                // What earlier stages spoiled along the edge of the region.
                let judged = if round % 5 == 0 { 3.0 } else { 0.0 };
                let known =
                    Known::new(&all, &chunk, (matrix, matrix.as_slice()), step, 0.0, judged);
                let kept = chunk.kept().unwrap();
                let mut missing = Vec::new();
                for i in 0..=SIDE {
                    for j in 0..=SIDE {
                        let x = catalog[0] + i as f64 * spacing;
                        let y = catalog[1] + j as f64 * 60.0 / SIDE as f64;
                        let to = |m: &Matrix| m.point([x, y, 0.0]);
                        let there = matrix.as_ref().map_or([x, y, 0.0], to);
                        if !kept.contains(x, y) {
                            missing.push(there);
                        }
                    }
                }
                if known.is_everything() {
                    assert!(missing.is_empty());
                }
                for _ in 0..20 {
                    let place = [
                        catalog[0] - 30.0 + 140.0 * unit(),
                        catalog[1] - 30.0 + 120.0 * unit(),
                        0.0,
                    ];
                    let [x, y, _] = matrix.as_ref().map_or(place, |m| m.point(place));
                    let radius = 40.0 * unit() * unit();
                    let by_disc = known.covers_disc(x, y, radius);
                    let angle = 7.0 * unit();
                    let (s, c) = angle.sin_cos();
                    let by_half = known.covers_left([[x, y], [x + 9.0 * c, y + 9.0 * s]]);
                    let away = |p: &[f64; 3]| (p[0] - x).hypot(p[1] - y) - radius;
                    let right = |p: &[f64; 3]| s * (p[0] - x) - c * (p[1] - y);
                    // From the nearest place that was not read, on the lattice.
                    let disc = missing.iter().map(away).fold(f64::INFINITY, f64::min);
                    let half = missing.iter().map(right).fold(f64::INFINITY, f64::min);
                    for (k, (is_covered, distance)) in
                        [(by_disc, disc), (by_half, half)].into_iter().enumerate()
                    {
                        seen[k][usize::from(is_covered)] += 1;
                        if is_covered {
                            assert!(distance > judged + 1.4 * step, "{round} {k}: {distance}");
                        } else {
                            assert!(distance < judged + 2.0 * spacing, "{round} {k}: {distance}");
                        }
                    }
                }
            }
        }
        let least = if cfg!(miri) { 0 } else { 1000 };
        assert!(seen.as_flattened().iter().all(|&n| n > least), "{seen:?}");
    }

    #[test]
    fn a_matrix_that_does_not_keep_distances_leaves_all_or_nothing() {
        let boxes = [[0.0, 0.0, 10.0, 10.0], [10.0, 0.0, 20.0, 10.0]];
        let mut numbers = [0.0; 16];
        for (at, number) in [(0, 2.0), (5, 1.0), (10, 1.0), (15, 1.0)] {
            numbers[at] = number;
        }
        let scaled = Matrix::new(numbers).unwrap();
        numbers[0] = 0.0;
        let flat = Matrix::new(numbers).unwrap();
        for matrix in [scaled, flat] {
            for (buffer, everything) in [(1.0, false), (10.0, true)] {
                let all = chunks(&boxes, 0.0, &[], buffer);
                let known = Known::new(
                    &all,
                    &all.get(0).unwrap(),
                    (Some(matrix), &[matrix]),
                    0.01,
                    0.0,
                    0.0,
                );
                assert_eq!(known.is_everything(), everything);
                assert_eq!(known.covers_disc(1.0, 5.0, 0.1), everything);
                assert_eq!(known.covers_left([[1.0, 1.0], [1.0, 2.0]]), everything);
            }
        }
    }

    /// Circles of flat triangles, and sides of no length.
    #[test]
    fn numbers_that_are_none_cover_nothing() {
        let boxes = [[0.0, 0.0, 10.0, 10.0], [10.0, 0.0, 20.0, 10.0]];
        let circle = Query::Circle {
            x: 5.0,
            y: 5.0,
            radius: 5.0,
        };
        for all in [
            chunks(&boxes, 0.0, &[], 1.0),
            chunks(&boxes, 0.0, &[circle], 1.0),
        ] {
            let known = Known::new(&all, &all.get(0).unwrap(), (None, &[]), 0.01, 0.0, 0.0);
            assert!(!known.is_everything() && known.covers_disc(5.0, 5.0, 1.0));
            for [x, y, radius] in [
                [5.0, 5.0, f64::INFINITY],
                [5.0, 5.0, f64::NAN],
                [f64::NAN, 5.0, 1.0],
                [f64::INFINITY, 5.0, f64::INFINITY],
                [-1e300, 5.0, 1e300],
            ] {
                assert!(!known.covers_disc(x, y, radius), "{x} {y} {radius}");
            }
            assert!(!known.covers_left([[1.0, 1.0], [1.0, 1.0]]));
            assert!(!known.covers_left([[1.0, 1.0], [f64::NAN, 1.0]]));
        }
    }

    /// A matrix with these numbers of x and y, the rest that of no change.
    fn flat([a, b, c, d]: [f64; 4], tilt: f64, [x, y, z]: [f64; 3]) -> Matrix {
        let rows = [
            [a, b, tilt, x],
            [c, d, 0.0, y],
            [0.0, 0.0, 1.0, z],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let numbers: Vec<f64> = rows.into_iter().flatten().collect();
        Matrix::new(numbers.try_into().unwrap()).unwrap()
    }

    /// Two files of 20 by 20 km side by side, without a buffer, and what the first knows
    /// behind these matrices.
    fn known_behind(each: &[Matrix], step: f64) -> (Matrix, Known) {
        let boxes = [[0.0, 0.0, 2e4, 2e4], [2e4, 0.0, 4e4, 2e4]];
        let all = chunks(&boxes, 0.0, &[], 0.0);
        let moved = each.iter().copied().reduce(|a, b| a.then(&b));
        let known = Known::new(&all, &all.get(0).unwrap(), (moved, each), step, 0.0, 0.0);
        (moved.unwrap(), known)
    }

    /// A turn of 30 degrees written with six decimals makes a circle of 5 km 1.75 mm
    /// smaller, which is more than √2 steps of 1 mm: taken back it is larger by that,
    /// and by twice that behind two of them. The circle that just reaches what was not
    /// read is not covered, and one a little farther away is.
    #[test]
    fn a_turn_of_six_decimals_stretches_a_large_circle() {
        const RADIUS: f64 = 5000.0;
        let (step, turn) = (0.001, [0.866_025, -0.5, 0.5, 0.866_025]);
        let first = flat(turn, 0.0, [1000.0, -300.0, 0.0]);
        let second = flat(turn, 0.0, [-70.0, 4000.0, 0.0]);
        for each in [&[first][..], &[first, second]] {
            let count = each.len() as f64;
            let (moved, known) = known_behind(each, step);
            let shrunk = f64::hypot(0.866_025, 0.5).powi(each.len() as i32);
            let grown = RADIUS / shrunk - RADIUS;
            assert!((grown - 0.00175 * count).abs() < 2e-5, "{grown}");
            let rounded = SQRT_2 * step * (1.0 + count);
            let is_covered = |away: f64| {
                let [x, y, _] = moved.point([2e4 - RADIUS - away, 1e4, 0.0]);
                known.covers_disc(x, y, RADIUS)
            };
            assert!(!is_covered(grown + rounded - 1e-5), "{count}");
            // 10 mm for each matrix, 2·10⁻⁶ of the radius.
            assert!(is_covered(0.01 * count + rounded + 1e-5), "{count}");
            // The half plane west of a line, on its left on the way north.
            let is_left = |away: f64| {
                let ends = [[2e4 - away, 1e4], [2e4 - away, 1e4 + 10.0]];
                known.covers_left(ends.map(|[x, y]| {
                    let [x, y, _] = moved.point([x, y, 0.0]);
                    [x, y]
                }))
            };
            assert!(
                !is_left(rounded - 1e-5) && is_left(rounded + 1e-4),
                "{count}"
            );
        }
    }

    /// Two matrices that each pass, and whose product does not.
    #[test]
    fn matrices_are_judged_one_by_one() {
        let wide = 1.0 + 0.45e-6;
        let each = [flat([wide, 0.0, 0.0, wide], 0.0, [0.0; 3]); 2];
        let (moved, known) = known_behind(&each, 0.001);
        assert!(each[0].keeps_distances() && !moved.keeps_distances());
        assert!(known.covers_disc(1e4, 1e4, 100.0));
        let apart = [flat([1.1, 0.0, 0.0, 1.0], 0.0, [0.0; 3]), each[0]];
        assert!(!known_behind(&apart, 0.001).1.covers_disc(1e4, 1e4, 100.0));
    }

    /// A matrix that tilts a little moves a point by its height as it was read, however
    /// far it is lifted.
    #[test]
    fn a_tilt_counts_from_the_heights_that_were_read() {
        let each = [flat([1.0, 0.0, 0.0, 1.0], 0.9e-6, [0.0, 0.0, 1e9])];
        let (_, known) = known_behind(&each, 0.001);
        // A point at the edge of what was not read, 100 km high, is moved by 9 cm.
        for (away, is_covered) in [(1.089, false), (1.095, true)] {
            assert_eq!(
                known.covers_disc(2e4 - away, 1e4, 1.0),
                is_covered,
                "{away}"
            );
        }
    }

    /// A shear of z, which `check` false lets pass, and then a tilt within 10⁻⁶ stretch x
    /// by far more than 10⁻⁶: a circle is stretched as the product does.
    #[test]
    fn a_shear_of_z_and_a_tilt_stretch_together() {
        let mut numbers = flat([1.0, 0.0, 0.0, 1.0], 0.0, [0.0; 3]).rows();
        numbers[2][0] = 100.0;
        let shear = Matrix::new(numbers.as_flattened().try_into().unwrap()).unwrap();
        // x' = x + 0.9e-6 (100 x + z), and the way back shrinks by 9·10⁻⁵, or grows when
        // the tilt goes the other way.
        for tilt in [0.9e-6, -0.9e-6] {
            let each = [shear, flat([1.0, 0.0, 0.0, 1.0], tilt, [0.0; 3])];
            assert!(each.iter().all(Matrix::keeps_distances));
            let (moved, known) = known_behind(&each, 0.001);
            // Of 5 km: 45 cm, and 9 cm for the tilt of what is high.
            let reach = |away: f64| {
                let [x, y, _] = moved.point([2e4 - 5000.0 - away, 1e4, 0.0]);
                known.covers_disc(x, y, 5000.0)
            };
            assert!(!reach(0.44) && reach(0.56), "{tilt}");
        }
    }
}
