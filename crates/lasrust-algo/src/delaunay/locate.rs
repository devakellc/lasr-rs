//! Which triangle holds a place.

use std::borrow::Borrow;

use super::{Delaunay, Error, NONE, next};
use crate::plane::{Place, Site, interpolate, orient_place};

/// About how many triangles share a cell of the locator.
const PER_CELL: usize = 4;

/// One in so many points, those farthest from the middle, does not count for the
/// extent of the grid.
const FAR: usize = 64;

/// The most triangles, for each cell, through which the walks to the middles of the
/// empty cells go.
const WALKS: usize = 64;

/// Finds the triangles that hold places: a grid over the triangulation with a
/// triangle near each cell, from which a query walks to its place. It is made
/// once, in one pass, takes about a byte for each triangle, and serves any number
/// of threads, each with a [`Cursor`] of its own. It has the triangulation or
/// borrows it.
///
/// A few points far from all others cost nothing: a walk to a place beyond the grid goes
/// on from the last one when that is nearer. In a gap between the points, where triangles
/// are long and cells have none of their corners, a cell has the triangle at its middle.
/// Finding these takes a limited work: when most points lie on the borders of gaps, such
/// as on two lines far apart that are not along an axis, some are not found, and walks
/// from there are long.
#[derive(Debug)]
pub struct Locator<D> {
    delaunay: D,
    grid: Grid,
}

#[derive(Debug)]
struct Grid {
    /// Where the grid starts, and its cells for each step.
    origin: Site,
    end: Site,
    per_step: [f64; 2],
    columns: usize,
    rows: usize,
    /// A triangle for each cell.
    starts: Vec<u32>,
    /// Through how many the walks to them went.
    steps: u64,
}

/// Looks up places one after the other. The next place is found faster when it
/// is near the last; what is found does not depend on the order.
#[derive(Clone, Debug)]
pub struct Cursor<'a> {
    delaunay: &'a Delaunay,
    grid: &'a Grid,
    /// The last place, and the triangle where its walk ended.
    last: Option<Site>,
    cell: usize,
    triangle: u32,
    steps: u64,
}

/// Where a place lies in a triangulation.
#[derive(Clone, Copy, Debug)]
pub struct Position(Kind);

#[derive(Clone, Copy, Debug)]
enum Kind {
    /// Beyond this side of the hull.
    Outside(u32),
    Inside(u32),
    /// On this side of a triangle, and of the one beyond.
    Side(u32),
    /// On the corner from which this side leaves.
    Corner(u32),
}

impl<D: Borrow<Delaunay>> Locator<D> {
    /// A locator for the triangles of `delaunay`.
    ///
    /// # Errors
    ///
    /// [`Error::Stopped`] when `stop` said so: it is asked every some ten milliseconds,
    /// as by [`Delaunay::new`].
    pub fn new(delaunay: D, stop: &(dyn Fn() -> bool + Sync)) -> Result<Self, Error> {
        let grid = Grid::new(delaunay.borrow(), stop)?;
        Ok(Self { delaunay, grid })
    }

    /// The triangulation.
    pub fn delaunay(&self) -> &Delaunay {
        self.delaunay.borrow()
    }

    /// Through how many triangles the walks went that made it.
    pub fn steps(&self) -> u64 {
        self.grid.steps
    }

    /// A cursor, for one thread.
    pub fn cursor(&self) -> Cursor<'_> {
        Cursor {
            delaunay: self.delaunay(),
            grid: &self.grid,
            last: None,
            cell: usize::MAX,
            triangle: 0,
            steps: 0,
        }
    }

    #[cfg(test)]
    pub(super) fn cells(&self) -> usize {
        self.grid.starts.len()
    }
}

impl Locator<Delaunay> {
    /// The bytes that a locator takes for a triangulation of `points` points, beside
    /// those of the triangulation.
    pub fn memory(points: u64) -> u64 {
        // At most two triangles for each point.
        (2 * points).div_ceil(PER_CELL as u64) * 4
    }

    /// The bytes that it holds, those of the triangulation included.
    pub fn held(&self) -> usize {
        self.delaunay.held() + self.grid.starts.capacity() * size_of::<u32>()
    }
}

impl Grid {
    fn new(delaunay: &Delaunay, stop: &(dyn Fn() -> bool + Sync)) -> Result<Self, Error> {
        /// So many take some ten milliseconds.
        const AT_ONCE: usize = 1 << 20;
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
        // The sites are in the order of their distance from their mean.
        let near = &sites[..sites.len() - sites.len() / FAR];
        let (origin, end) = extent(&mut near.iter().copied());
        let steps = [0, 1].map(|k| f64::from(end[k]) - f64::from(origin[k]) + 1.0);
        let cells = delaunay.triangles.len().div_ceil(PER_CELL);
        let columns = (cells as f64 * steps[0] / steps[1]).sqrt() as usize;
        let columns = columns.clamp(1, cells);
        let rows = cells / columns;
        let mut grid = Self {
            origin,
            end,
            per_step: [columns as f64 / steps[0], rows as f64 / steps[1]],
            columns,
            rows,
            starts: vec![NONE; columns * rows],
            steps: 0,
        };
        for (part, triangles) in delaunay.triangles.chunks(AT_ONCE).enumerate() {
            if stop() {
                return Err(Error::Stopped);
            }
            for (t, triangle) in ((part * AT_ONCE) as u32..).zip(triangles) {
                let cell = grid.cell(delaunay.sites[triangle.corners[0] as usize]);
                grid.starts[cell] = t;
            }
        }
        grid.fill(delaunay, stop)?;
        Ok(grid)
    }

    /// Gives each empty cell the triangle at its middle, or near it at the hull. The
    /// walks to it from the cell before it and from the one above go side by side: along
    /// a gap one of them crosses the triangles, and the other hardly any.
    fn fill(&mut self, delaunay: &Delaunay, stop: &dyn Fn() -> bool) -> Result<(), Error> {
        /// So many steps take some ten milliseconds.
        const AT_ONCE: usize = 1 << 18;
        let most = WALKS.saturating_mul(self.starts.len());
        let mut left = most;
        let mut asks = most;
        for cell in 0..self.starts.len() {
            if self.starts[cell] != NONE {
                continue;
            }
            let (row, column) = (cell / self.columns, cell % self.columns);
            let before = if column > 0 {
                cell.checked_sub(1)
            } else {
                None
            };
            let above = cell.checked_sub(self.columns);
            let [before, above] = [before, above].map(|c| c.map(|c| self.starts[c]));
            let mut walks = [before.or(above).unwrap_or(0), above.or(before).unwrap_or(0)];
            let middle = [0, 1].map(|k| {
                let at = ([column, row][k] as f64 + 0.5) / self.per_step[k];
                (f64::from(self.origin[k]) + at) as i32
            });
            let mut turn = 0;
            while left > 0 {
                left -= 1;
                match look(delaunay, walks[turn], middle.into()) {
                    Ok(_) => break,
                    Err(beyond) => walks[turn] = beyond,
                }
                turn = 1 - turn;
            }
            self.starts[cell] = walks[turn];
            // Between the cells and not within a walk, which is mostly short beside so many
            // steps.
            if asks - left >= AT_ONCE {
                asks = left;
                if stop() {
                    return Err(Error::Stopped);
                }
            }
        }
        self.steps = (most - left) as u64;
        Ok(())
    }

    /// The square of the distance of a site from the grid, in steps, 0 in it.
    fn beyond(&self, site: Site) -> f64 {
        apart(
            site,
            [0, 1].map(|k| site[k].clamp(self.origin[k], self.end[k])),
        )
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

/// The square of a distance, in steps.
fn apart(a: Site, b: Site) -> f64 {
    let [x, y] = [0, 1].map(|k| f64::from(a[k]) - f64::from(b[k]));
    x * x + y * y
}

/// Where a place lies that this triangle holds, or beyond whose side at the hull it is;
/// otherwise the next triangle on the way to it.
///
/// Each step crosses a side beyond which the place lies. The planes through the lifted
/// corners of the triangles (`plane`) get higher over the place with each step, so that no
/// triangle comes twice.
#[inline]
fn look(delaunay: &Delaunay, triangle: u32, place: Place) -> Result<Position, u32> {
    let sides = 3 * triangle;
    let mut on = [false; 3];
    for k in 0..3 {
        let [a, b] = delaunay.ends(sides + k);
        match orient_place(a, b, place) {
            1.. => {
                return match delaunay.beyond(sides + k) {
                    NONE => Ok(Position(Kind::Outside(sides + k))),
                    beyond => Err(beyond / 3),
                };
            }
            0 => on[k as usize] = true,
            _ => {}
        }
    }
    Ok(Position(match on {
        [false, false, false] => Kind::Inside(triangle),
        [true, false, false] => Kind::Side(sides),
        [false, true, false] => Kind::Side(sides + 1),
        [false, false, true] => Kind::Side(sides + 2),
        // On two sides: where the first ends and the second starts.
        [true, true, _] => Kind::Corner(sides + 1),
        [_, true, true] => Kind::Corner(sides + 2),
        [true, _, true] => Kind::Corner(sides),
    }))
}

impl Cursor<'_> {
    /// Where `place` lies. A place on a side or a corner is found to be on it,
    /// not in one of its triangles.
    pub fn find(&mut self, place: Place) -> Position {
        let site = place.nearest();
        let cell = self.grid.cell(site);
        // Beyond the grid the last place can be nearer than any cell.
        let is_near = |last| apart(site, last) < self.grid.beyond(site);
        let goes_on = cell == self.cell || self.last.is_some_and(is_near);
        if !goes_on {
            self.triangle = self.grid.starts[cell];
        }
        (self.last, self.cell) = (Some(site), cell);
        loop {
            self.steps += 1;
            match look(self.delaunay, self.triangle, place) {
                Ok(position) => return position,
                Err(beyond) => self.triangle = beyond,
            }
        }
    }

    /// Through how many triangles the walks to all places so far went: the work, beside
    /// which nothing grows with the number of points.
    pub fn steps(&self) -> u64 {
        self.steps
    }
}

impl Position {
    /// Whether no triangle holds the place, not even with a side.
    pub fn is_outside(&self) -> bool {
        matches!(self.0, Kind::Outside(_))
    }
}

/// Some of the sides of the hull of a triangulation, to find out whether a place lies
/// beyond one of them ([`Delaunay::is_beyond`]).
#[derive(Clone, Debug)]
pub struct HullSides {
    /// The corners from which the sides leave, in ascending order, each with the place
    /// of its side along the hull.
    places: Vec<[u32; 2]>,
    /// For each side of the hull, clockwise, the nearest of these from it on, both ways;
    /// [`NONE`] when there is none at all.
    ahead: Vec<u32>,
    back: Vec<u32>,
}

impl HullSides {
    /// The bytes that they hold.
    pub fn held(&self) -> usize {
        self.places.capacity() * size_of::<[u32; 2]>()
            + (self.ahead.capacity() + self.back.capacity()) * size_of::<u32>()
    }

    /// Whether the side from the point at this place of [`Delaunay::hull`] to the next is
    /// one of them.
    pub fn has(&self, place: usize) -> bool {
        self.ahead[place] as usize == place
    }
}

impl Delaunay {
    /// The sides of the hull that `takes` accepts, each given by the coordinates of its
    /// ends: the triangles are on the right of the way from the first to the second.
    pub fn hull_sides(&self, mut takes: impl FnMut([[f64; 2]; 2]) -> bool) -> HullSides {
        let count = self.hull.len();
        let at = |place: usize| {
            self.plane
                .coordinates(self.sites[self.hull[place] as usize])
        };
        let is_taken = (0..count).map(|k| takes([at(k), at((k + 1) % count)]));
        let is_taken: Vec<bool> = is_taken.collect();
        let mut places: Vec<_> = (0..).zip(&self.hull).map(|(k, &p)| [p, k]).collect();
        places.sort_unstable();
        // Twice around, so that what lies across the start is seen.
        let nearest = |order: &mut dyn Iterator<Item = usize>| {
            let (mut last, mut all) = (NONE, vec![NONE; count]);
            for k in order {
                if is_taken[k] {
                    last = k as u32;
                }
                all[k] = last;
            }
            all
        };
        HullSides {
            places,
            ahead: nearest(&mut (0..count).chain(0..count).rev()),
            back: nearest(&mut (0..count).chain(0..count)),
        }
    }

    /// Whether a place that lies at `position`, outside all triangles, is strictly
    /// beyond one of these sides of the hull.
    pub fn is_beyond(&self, position: Position, place: Place, sides: &HullSides) -> bool {
        let Kind::Outside(side) = position.0 else {
            return false;
        };
        let corner = self.corner(side);
        let at = sides.places.partition_point(|&[p, _]| p < corner);
        let [_, side] = sides.places[at];
        // The sides beyond which the place lies follow one another, and `side` is one:
        // when any of them is in the list, so is the nearest one way or the other.
        [&sides.ahead, &sides.back].into_iter().any(|nearest| {
            let k = nearest[side as usize];
            k != NONE && {
                let end = |k: usize| self.sites[self.hull[k] as usize];
                let next = (k as usize + 1) % self.hull.len();
                orient_place(end(k as usize), end(next), place) > 0
            }
        })
    }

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
            Kind::Outside(_) => return None,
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
