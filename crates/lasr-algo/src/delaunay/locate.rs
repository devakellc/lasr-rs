//! Which triangle holds a place.

use super::{Delaunay, NONE, next};
use crate::plane::{Place, Site, interpolate, orient_place};

/// About how many triangles share a cell of the locator.
const PER_CELL: usize = 4;

/// Finds the triangles that hold places: a grid over the triangulation with a
/// triangle near each cell, from which a query walks to its place. It is made
/// once, in one pass, takes about a byte for each triangle, and serves any number
/// of threads, each with a [`Cursor`] of its own.
#[derive(Debug)]
pub struct Locator<'a> {
    delaunay: &'a Delaunay,
    /// The least and the greatest numbers of the sites.
    least: Site,
    greatest: Site,
    /// Cells for each step.
    per_step: [f64; 2],
    columns: usize,
    /// A triangle for each cell.
    starts: Vec<u32>,
}

/// Looks up places one after the other. The next place is found faster when it
/// is near the last; what is found does not depend on the order.
#[derive(Clone, Debug)]
pub struct Cursor<'a> {
    locator: &'a Locator<'a>,
    cell: usize,
    triangle: u32,
}

/// Where a place lies in a triangulation.
#[derive(Clone, Copy, Debug)]
pub struct Position(Kind);

#[derive(Clone, Copy, Debug)]
enum Kind {
    Outside,
    Inside(u32),
    /// On this side of a triangle, and of the one beyond.
    Side(u32),
    /// On the corner from which this side leaves.
    Corner(u32),
}

impl<'a> Locator<'a> {
    /// A locator for the triangles of `delaunay`.
    pub fn new(delaunay: &'a Delaunay) -> Self {
        let mut least = [i32::MAX; 2];
        let mut greatest = [i32::MIN; 2];
        for &point in &delaunay.hull {
            let site = delaunay.sites[point as usize];
            for k in 0..2 {
                least[k] = least[k].min(site[k]);
                greatest[k] = greatest[k].max(site[k]);
            }
        }
        let steps = [0, 1].map(|k| f64::from(greatest[k]) - f64::from(least[k]) + 1.0);
        let cells = delaunay.triangles.len().div_ceil(PER_CELL);
        let columns = (cells as f64 * steps[0] / steps[1]).sqrt() as usize;
        let columns = columns.clamp(1, cells);
        let rows = cells / columns;
        let mut locator = Self {
            delaunay,
            least,
            greatest,
            per_step: [columns as f64 / steps[0], rows as f64 / steps[1]],
            columns,
            starts: vec![NONE; columns * rows],
        };
        for (t, triangle) in (0..).zip(&delaunay.triangles) {
            let cell = locator.cell(delaunay.sites[triangle.corners[0] as usize]);
            locator.starts[cell] = t;
        }
        // An empty cell has the triangle of the cell before it.
        let mut last = 0;
        for start in &mut locator.starts {
            if *start == NONE {
                *start = last;
            }
            last = *start;
        }
        locator
    }

    /// The bytes that a locator takes for a triangulation of `points` points.
    pub fn memory(points: u64) -> u64 {
        // At most two triangles for each point.
        (2 * points).div_ceil(PER_CELL as u64) * 4
    }

    /// A cursor, for one thread.
    pub fn cursor(&self) -> Cursor<'_> {
        Cursor {
            locator: self,
            cell: usize::MAX,
            triangle: 0,
        }
    }

    /// The cell of a site between the least and the greatest.
    #[inline]
    fn cell(&self, site: Site) -> usize {
        let [column, row] = [0, 1].map(|k| {
            // One more step than there are makes the quotient smaller than the
            // number of cells, by far more than it is rounded.
            ((f64::from(site[k]) - f64::from(self.least[k])) * self.per_step[k]) as usize
        });
        row * self.columns + column
    }
}

impl Cursor<'_> {
    /// Where `place` lies. A place on a side or a corner is found to be on it,
    /// not in one of its triangles.
    pub fn find(&mut self, place: Place) -> Position {
        let Locator {
            delaunay,
            least,
            greatest,
            ..
        } = self.locator;
        let Some(site) = place.floor() else {
            return Position(Kind::Outside);
        };
        let within = |k: usize| least[k] <= site[k] && site[k] <= greatest[k];
        if !(within(0) && within(1)) {
            return Position(Kind::Outside);
        }
        let cell = self.locator.cell(site);
        if cell != self.cell {
            self.cell = cell;
            self.triangle = self.locator.starts[cell];
        }
        // Each step crosses a side beyond which the place lies. The planes
        // through the lifted corners of the triangles (`plane`) get higher over
        // the place with each step, so that no triangle comes twice.
        'walk: loop {
            let sides = 3 * self.triangle;
            let mut on = [false; 3];
            for k in 0..3 {
                let [a, b] = delaunay.ends(sides + k);
                match orient_place(a, b, place) {
                    1.. => {
                        let beyond = delaunay.beyond(sides + k);
                        if beyond == NONE {
                            return Position(Kind::Outside);
                        }
                        self.triangle = beyond / 3;
                        continue 'walk;
                    }
                    0 => on[k as usize] = true,
                    _ => {}
                }
            }
            return Position(match on {
                [false, false, false] => Kind::Inside(self.triangle),
                [true, false, false] => Kind::Side(sides),
                [false, true, false] => Kind::Side(sides + 1),
                [false, false, true] => Kind::Side(sides + 2),
                // On two sides: where the first ends and the second starts.
                [true, true, _] => Kind::Corner(sides + 1),
                [_, true, true] => Kind::Corner(sides + 2),
                [true, _, true] => Kind::Corner(sides),
            });
        }
    }
}

impl Delaunay {
    /// The first triangle that holds the place at `position` and that `keep`
    /// accepts: that around it, one of the two beside its side, or one of those
    /// around its corner.
    pub fn holds(&self, position: Position, mut keep: impl FnMut(u32) -> bool) -> Option<u32> {
        match position.0 {
            Kind::Outside => None,
            Kind::Inside(t) => Some(t).filter(|&t| keep(t)),
            Kind::Side(side) => {
                let two = [side, self.beyond(side)];
                let mut two = two.into_iter().filter(|&s| s != NONE).map(|s| s / 3);
                two.find(|&t| keep(t))
            }
            Kind::Corner(start) => {
                // Around the corner one way, and from the hull on the other.
                let mut side = start;
                loop {
                    if keep(side / 3) {
                        return Some(side / 3);
                    }
                    let into = super::previous(side);
                    side = self.beyond(into);
                    if side == start {
                        return None;
                    }
                    if side == NONE {
                        break;
                    }
                }
                side = start;
                loop {
                    let back = self.beyond(side);
                    if back == NONE {
                        return None;
                    }
                    side = next(back);
                    if keep(side / 3) {
                        return Some(side / 3);
                    }
                }
            }
        }
    }

    /// The value at `place`, which lies at `position`, between the values of the
    /// points, `value`, in a triangle that `keep` accepts; `None` when no such
    /// triangle holds it.
    ///
    /// The result depends on the corners of the triangle around the place alone,
    /// on a side on its two ends, and on a corner it is the value there, each to
    /// the last bit (see [`interpolate`]): it is the same in every triangulation
    /// that has the triangle, that of another chunk for example.
    pub fn interpolate(
        &self,
        position: Position,
        place: Place,
        keep: impl FnMut(u32) -> bool,
        value: impl Fn(u32) -> f64,
    ) -> Option<f64> {
        let t = self.holds(position, keep)?;
        Some(interpolate(self.sites(t), self.points(t).map(value), place))
    }
}
