//! Which triangle holds a place.

use super::{Delaunay, NONE, next};
use crate::plane::{Place, Site, interpolate, orient_place};

/// About how many triangles share a cell of the locator.
const PER_CELL: usize = 4;

/// One in so many points, those farthest from the middle, does not count for the
/// extent of the grid.
const FAR: usize = 64;

/// Finds the triangles that hold places: a grid over the triangulation with a
/// triangle near each cell, from which a query walks to its place. It is made
/// once, in one pass, takes about a byte for each triangle, and serves any number
/// of threads, each with a [`Cursor`] of its own.
///
/// A few points far from all others cost nothing. Where most cells are empty for
/// another reason, such as points on two lines far apart, the walks are long:
/// places near one another are still found fast one after the other, but others
/// can take 0.1 ms each among 20,000 points, and more among more.
#[derive(Debug)]
pub struct Locator<'a> {
    delaunay: &'a Delaunay,
    /// The least and the greatest numbers of the sites.
    least: Site,
    greatest: Site,
    /// Where the grid starts, and its cells for each step.
    origin: Site,
    per_step: [f64; 2],
    columns: usize,
    rows: usize,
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
        let extent = |sites: &mut dyn Iterator<Item = Site>| {
            let (mut least, mut greatest) = ([i32::MAX; 2], [i32::MIN; 2]);
            for site in sites {
                for k in 0..2 {
                    least[k] = least[k].min(site[k]);
                    greatest[k] = greatest[k].max(site[k]);
                }
            }
            (least, greatest)
        };
        let sites = &delaunay.sites;
        let (least, greatest) = extent(&mut delaunay.hull.iter().map(|&p| sites[p as usize]));
        // The sites are in the order of their distance from their mean.
        let near = &sites[..sites.len() - sites.len() / FAR];
        let (origin, end) = extent(&mut near.iter().copied());
        let steps = [0, 1].map(|k| f64::from(end[k]) - f64::from(origin[k]) + 1.0);
        let cells = delaunay.triangles.len().div_ceil(PER_CELL);
        let columns = (cells as f64 * steps[0] / steps[1]).sqrt() as usize;
        let columns = columns.clamp(1, cells);
        let rows = cells / columns;
        let mut locator = Self {
            delaunay,
            least,
            greatest,
            origin,
            per_step: [columns as f64 / steps[0], rows as f64 / steps[1]],
            columns,
            rows,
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

    #[cfg(test)]
    pub(super) fn cells(&self) -> usize {
        self.starts.len()
    }

    /// A cursor, for one thread.
    pub fn cursor(&self) -> Cursor<'_> {
        Cursor {
            locator: self,
            cell: usize::MAX,
            triangle: 0,
        }
    }

    /// The cell of a site: beyond the grid the nearest.
    #[inline]
    fn cell(&self, site: Site) -> usize {
        let of = |k: usize, cells: usize| {
            let from = f64::from(site[k]) - f64::from(self.origin[k]);
            // What is below 0 becomes 0.
            ((from * self.per_step[k]) as usize).min(cells - 1)
        };
        of(1, self.rows) * self.columns + of(0, self.columns)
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
    /// The triangle that holds the place at `position` and that `keep` accepts:
    /// that around it, one of the two beside its side, or one of those around its
    /// corner. Of several it is the one whose least corner, by X and then Y, is
    /// the least, then its second corner, then its third: a rule that the sites
    /// alone decide, so that two chunks that have the triangles agree.
    pub fn holds(&self, position: Position, mut keep: impl FnMut(u32) -> bool) -> Option<u32> {
        let mut best = None;
        let mut look = |side: u32| {
            let t = side / 3;
            if keep(t) {
                let mut sites = self.sites(t);
                sites.sort_unstable();
                if best.is_none_or(|(least, _)| sites < least) {
                    best = Some((sites, t));
                }
            }
        };
        match position.0 {
            Kind::Outside => return None,
            Kind::Inside(t) => return Some(t).filter(|&t| keep(t)),
            Kind::Side(side) => {
                look(side);
                let beyond = self.beyond(side);
                if beyond != NONE {
                    look(beyond);
                }
            }
            Kind::Corner(start) => {
                // Around the corner one way, and from the hull on the other.
                let mut side = start;
                loop {
                    look(side);
                    side = self.beyond(super::previous(side));
                    if side == start || side == NONE {
                        break;
                    }
                }
                if side == NONE {
                    let mut back = self.beyond(start);
                    while back != NONE {
                        look(next(back));
                        back = self.beyond(next(back));
                    }
                }
            }
        }
        best.map(|(_, t)| t)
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
