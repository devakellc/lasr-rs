//! The tops of trees in the layers of a canopy: the kernel of `multichm` (FX-38,
//! ST-39).
//!
//! After Eysn and others (2015), A benchmark of lidar-based single tree detection
//! methods using heterogeneous forest data from the Alpine Space, Forests 6, 1721-1747.
//! The layers, their candidates, the rules by depth and the choice among them are ported
//! from a fork of lasR, `devakellc/lasR` (GPL-3.0), commit `8c038488`: `LASRmultichm` of
//! `src/LASRstages/multichm.cpp`. What differs is said at [`find`].

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;

use rayon::prelude::*;

use crate::mask::Mask;
use crate::tops::Windows;
use crate::voxels::Coordinates;

/// The parameters of [`find`], named as those of the stage.
#[derive(Clone, Debug, PartialEq)]
pub struct Parameters {
    /// The diameter of the window of a cell, by its height.
    pub windows: Windows,
    /// The least height of a tree.
    pub min_height: f64,
    /// How thick the band is that goes with each layer.
    pub layer_thickness: f64,
    /// A tree has no higher one nearer than this in x and y,
    pub dist_2d: f64,
    /// nor nearer than this in space.
    pub dist_3d: f64,
    /// Whether the height of a cell is its highest point, and not the 95th percentile.
    pub use_max: bool,
    /// The rules by depth.
    pub depth: Depth,
}

/// Which candidates of [`find`] are trees by how deep they lie under the canopy. The
/// default is without any of these rules.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Depth {
    /// The largest depth of a candidate below the first layer in a closed stand; 0 for
    /// any.
    pub depth_max: f64,
    /// The distance in x and y between any two trees of a closed stand, in the place of
    /// the other two; 0 for those, which then leave all candidates of the first layer.
    pub near_2d: f64,
    /// The least height of a candidate below the first layer.
    pub zmin: f64,
    /// The least height of one of the first layer.
    pub zmin_surface: f64,
    /// Whether a candidate that is too deep stays when it is lit.
    pub lit_union: bool,
    /// From which share of first returns above 2 on a stand is closed; 0 for every
    /// stand, below 0 for none.
    pub cover_min: f64,
    /// Whether the height of a tree is that of the returns above it without a gap.
    pub report_top: bool,
}

impl Default for Depth {
    fn default() -> Self {
        Self {
            depth_max: 0.0,
            near_2d: 0.0,
            zmin: 0.0,
            zmin_surface: 0.0,
            lit_union: false,
            cover_min: -1.0,
            report_top: false,
        }
    }
}

impl Depth {
    /// Whether there is any rule, so that the points above the candidates are looked at.
    pub fn is_used(&self) -> bool {
        self.depth_max > 0.0
            || self.near_2d > 0.0
            || self.zmin > 0.0
            || self.zmin_surface > 0.0
            || self.lit_union
            || self.cover_min >= 0.0
            || self.report_top
    }

    /// Whether whichever stand is closed counts, and goes by the returns of the chunk.
    pub fn goes_by_cover(&self) -> bool {
        self.cover_min > 0.0
    }
}

/// The largest radius of the column above a candidate, that of points without first
/// returns.
pub const COLUMN: f64 = 3.0;
/// Its smallest radius,
const LEAST_COLUMN: f64 = 1.0;
/// and the first returns that it holds on average in between.
const FIRST_IN_COLUMN: f64 = 8.0;
/// The largest step between two returns of a column without a gap.
const GAP: f64 = 1.5;
/// A lit top has this share of first returns among those this near to it in x and y and
/// in height,
const LIT: f64 = 0.75;
const NEAR: f64 = 1.0;
const BAND: f64 = 1.0;
/// and lies no deeper than this.
const LIT_DEPTH: f64 = 5.0;
/// Above this height a first return is one of the canopy.
const CANOPY: f64 = 2.0;

impl Parameters {
    /// That they are finite, the thickness and the distances above 0, and those of the
    /// depth not below, but for `cover_min` from -1.
    pub fn check(&self) -> Result<(), Error> {
        let of = &self.depth;
        let above = "a number above 0";
        let from = "a number of 0 or more";
        for (name, value, holds, needs) in [
            ("min_height", self.min_height, true, "a number"),
            (
                "layer_thickness",
                self.layer_thickness,
                self.layer_thickness > 0.0,
                above,
            ),
            ("dist_2d", self.dist_2d, self.dist_2d > 0.0, above),
            ("dist_3d", self.dist_3d, self.dist_3d > 0.0, above),
            ("depth_max", of.depth_max, of.depth_max >= 0.0, from),
            ("near_2d", of.near_2d, of.near_2d >= 0.0, from),
            ("zmin", of.zmin, of.zmin >= 0.0, from),
            (
                "zmin_surface",
                of.zmin_surface,
                of.zmin_surface >= 0.0,
                from,
            ),
            (
                "cover_min",
                of.cover_min,
                of.cover_min >= -1.0,
                "a number from -1",
            ),
        ] {
            if !(holds && value.is_finite()) {
                return Err(Error::Parameter { name, needs });
            }
        }
        Ok(())
    }

    /// How far around a place the points count for whether there is a tree: for its
    /// window, for the trees that exclude it and for those that exclude these. It can go
    /// on from tree to tree, so that no distance is enough for every cloud.
    pub fn reach(&self) -> f64 {
        let apart = self.dist_2d.max(self.dist_3d).max(self.depth.near_2d);
        let column = if self.depth.is_used() { COLUMN } else { 0.0 };
        2.0 * apart + (self.windows.largest() / 2.0).max(column)
    }
}

/// Why there are no trees.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// A parameter that makes no sense.
    Parameter {
        /// Its name.
        name: &'static str,
        /// What it must be.
        needs: &'static str,
    },
    /// The caller asked to stop.
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parameter { name, needs } => write!(f, "`{name}` must be {needs}"),
            Self::Stopped => f.write_str("the search for trees was stopped"),
        }
    }
}

impl std::error::Error for Error {}

/// Square cells of a grid, row by row from the north. Their centres are those of the
/// grid, so that two frames on one grid have the same numbers for them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// The west and the north edge of the grid.
    pub corner: [f64; 2],
    /// The side of a cell.
    pub res: f64,
    /// The row and the column of the first cell in the grid.
    pub first: [u32; 2],
    /// How many are in a row.
    pub ncols: usize,
    /// How many rows there are.
    pub nrows: usize,
}

impl Frame {
    fn place(&self, cell: usize) -> [usize; 2] {
        [cell / self.ncols, cell % self.ncols]
    }

    fn centre(&self, cell: usize) -> [f64; 2] {
        let [row, col] = self.place(cell);
        let along = |first: u32, at: usize| (f64::from(first) + at as f64 + 0.5) * self.res;
        [
            self.corner[0] + along(self.first[1], col),
            self.corner[1] - along(self.first[0], row),
        ]
    }

    /// The square of the distance between two cells.
    fn square(&self, a: usize, b: usize) -> f64 {
        let (a, b) = (self.place(a), self.place(b));
        let [row, col] = [0, 1].map(|axis| a[axis].abs_diff(b[axis]) as f64);
        (row * row + col * col) * self.res * self.res
    }
}

/// The cell of a point that is beside the frame.
pub const BESIDE: u32 = u32::MAX;

/// The first returns, of which the rules by depth ask.
#[derive(Clone, Copy, Debug)]
pub struct FirstReturns<'a> {
    /// Which points are first returns; `None` when the points do not say.
    pub are: Option<&'a Mask>,
    /// The points of the region without those of its buffer.
    pub core: &'a Mask,
    /// The area of that region.
    pub area: f64,
}

/// A tree that [`find`] found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Top {
    /// Its cell, by its place in the frame. It has no other tree.
    pub cell: u32,
    /// Its height: that of the cell in its layer, or that of the returns above it.
    pub height: f64,
}

/// The trees in the layers of a canopy, in the order of their cells.
///
/// The first layer is the height of each cell of the frame, the 95th percentile of its
/// points or the highest. Of a cell the points that are no more than `layer_thickness`
/// below its height go, and those that are left make the next layer, until no cell is as
/// high as `min_height`. In each layer a cell is a candidate when no other in the window
/// of its height is higher. Of equal ones the first is, row by row, and one that is no
/// candidate itself excludes none. A cell is a candidate once.
///
/// Of the candidates, from the highest on, of equal ones by x and then by y, each is a
/// tree that is not nearer than `dist_2d` in x and y or `dist_3d` in space to one that is
/// a tree already. [`Depth`] can leave some out before, by the points in a column around
/// each: its radius holds 8 first returns on average, and is from 1 to 3. All its lengths
/// are in the unit of the coordinates.
///
/// `cells` has the cell of each point, [`BESIDE`] for one beside the frame. `first` is needed
/// when [`Depth::is_used`].
///
/// Differences from the fork: cells at just `min_height` are looked at also when none is
/// higher, so that no other cell decides about them; and the cover of a disc is that of
/// the disc and not of the square around it.
///
/// The result depends on no number of threads (EN-40), nor on the order of the points.
/// `stop` is asked before each layer.
///
/// # Errors
///
/// [`Error::Stopped`] when `stop` said so. A parameter that makes no sense comes before
/// anything is allocated.
///
/// # Panics
///
/// When the masks or the cells are not of as many points as the coordinates, or one is a
/// cell that the frame does not have.
pub fn find(
    coordinates: &Coordinates<'_>,
    points: &Mask,
    first: Option<FirstReturns<'_>>,
    frame: &Frame,
    cells: Vec<u32>,
    parameters: &Parameters,
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<Top>, Error> {
    parameters.check()?;
    assert_eq!(points.len(), coordinates.len(), "the mask of another cloud");
    assert_eq!(cells.len(), coordinates.len(), "the cells of another cloud");
    if stop() {
        return Err(Error::Stopped);
    }
    let depth = &parameters.depth;
    let mut canopy = Canopy::new(coordinates, points, frame, cells, depth.is_used());
    let window = window(parameters.windows.largest() / 2.0, frame);
    let mut candidates = Vec::new();
    let mut layer = 0;
    canopy.measure(parameters, None);
    while !canopy.active.is_empty() {
        if stop() {
            return Err(Error::Stopped);
        }
        canopy.candidates(parameters, &window, layer == 0, &mut candidates);
        canopy.measure(parameters, Some(parameters.layer_thickness));
        layer += 1;
    }
    let mut is_closed = false;
    if let Some(first) = first.filter(|_| depth.is_used()) {
        let returns = Returns::new(coordinates, points, &first);
        is_closed = depth.cover_min == 0.0
            || depth.cover_min > 0.0 && returns.cover.is_some_and(|c| c >= depth.cover_min);
        let columns = Columns {
            coordinates,
            canopy: &canopy,
            first: first.are,
            radius: returns.radius,
        };
        candidates
            .par_iter_mut()
            .for_each(|candidate| columns.look(candidate));
        candidates.retain(|candidate| candidate.is_kept(depth, is_closed));
    }
    if stop() {
        return Err(Error::Stopped);
    }
    let mut trees = chosen(candidates, frame, parameters, is_closed);
    trees.sort_unstable_by_key(|tree| tree.cell);
    let top = |tree: Candidate| Top {
        cell: tree.cell,
        height: match depth.report_top {
            true => tree.above,
            false => tree.at[2],
        },
    };
    Ok(trees.into_iter().map(top).collect())
}

/// The most memory that [`find`] takes for so many points and cells, beside what it takes
/// for the candidates, of which a cell has one.
pub fn bytes(points: usize, cells: usize, depth: &Depth) -> u64 {
    const { assert!(size_of::<Column>() == 16 && size_of::<Candidate>() <= 80) };
    // The cell and the height, and the place in the cloud when it is asked for.
    let point = if depth.is_used() { 4 + 8 + 4 } else { 4 + 8 };
    // The column of a cell, its start, a mark, its place among the active, and its new
    // column while a layer is made.
    let cell = 16 + 4 + 1 + 4 + 24;
    (points as u64).saturating_mul(point) + (cells as u64).saturating_mul(cell + 80)
}

/// A cell that is a candidate, and what the points say of it.
#[derive(Clone, Copy, Debug)]
struct Candidate {
    cell: u32,
    /// The centre of the cell and its height in its layer.
    at: [f64; 3],
    is_first_layer: bool,
    /// The highest point that the cell has in its layer.
    highest: f64,
    /// How far the highest point of its column is above its height.
    depth: f64,
    /// The height that its column reaches without a gap.
    above: f64,
    /// Whether first returns see it.
    is_lit: bool,
}

impl Candidate {
    fn is_kept(&self, rules: &Depth, is_closed: bool) -> bool {
        if self.is_first_layer {
            return self.at[2] >= rules.zmin_surface;
        }
        let is_shallow = rules.depth_max <= 0.0
            || self.depth <= rules.depth_max
            || rules.lit_union && self.is_lit && self.depth <= LIT_DEPTH;
        self.at[2] >= rules.zmin && (!is_closed || is_shallow)
    }
}

/// The points that are left in a cell, and its height by them.
#[derive(Clone, Copy, Debug)]
struct Column {
    height: f64,
    left: u32,
}

/// The heights of the points by cell.
struct Canopy<'f> {
    frame: &'f Frame,
    /// Where the points of each cell begin.
    starts: Vec<u32>,
    /// The heights of those of a cell, the lowest first.
    heights: Vec<f64>,
    /// The points themselves in the order of the cells, when they are asked for.
    points: Vec<u32>,
    columns: Vec<Column>,
    is_candidate: Vec<bool>,
    /// The cells that are high enough, in their order.
    active: Vec<u32>,
}

/// How many cells are sorted in one piece of work.
const WORK: usize = 1 << 10;

impl<'f> Canopy<'f> {
    fn new(
        coordinates: &Coordinates<'_>,
        points: &Mask,
        frame: &'f Frame,
        mut cells: Vec<u32>,
        keeps_points: bool,
    ) -> Self {
        let count = frame.ncols * frame.nrows;
        cells.par_iter_mut().enumerate().for_each(|(point, cell)| {
            if !points.contains(point) {
                *cell = BESIDE;
            }
        });
        let mut starts = vec![0_u32; count + 1];
        let there = || (0_u32..).zip(&cells).filter(|(_, cell)| **cell != BESIDE);
        for (_, &cell) in there() {
            starts[cell as usize + 1] += 1;
        }
        let mut all = 0;
        for start in &mut starts {
            all += *start;
            *start = all;
        }
        let mut heights = vec![0.0; all as usize];
        let mut by_cell = vec![0; if keeps_points { all as usize } else { 0 }];
        // `starts` goes one cell ahead while they are put in, and back.
        for (point, &cell) in there() {
            let at = starts[cell as usize] as usize;
            heights[at] = coordinates.along(2, point as usize);
            if keeps_points {
                by_cell[at] = point;
            }
            starts[cell as usize] += 1;
        }
        starts.rotate_right(1);
        starts[0] = 0;
        let mut pieces = Vec::with_capacity(count.div_ceil(WORK));
        let mut rest = &mut heights[..];
        for first in (0..count).step_by(WORK) {
            let last = (first + WORK).min(count);
            let len = (starts[last] - starts[first]) as usize;
            let (piece, others) = rest.split_at_mut(len);
            pieces.push((first..last, piece));
            rest = others;
        }
        pieces.into_par_iter().for_each(|(cells, piece)| {
            let before = starts[cells.start];
            for cell in cells {
                let of = starts[cell] - before..starts[cell + 1] - before;
                piece[of.start as usize..of.end as usize].sort_unstable_by(f64::total_cmp);
            }
        });
        let columns = (0..count).map(|cell| Column {
            height: f64::NEG_INFINITY,
            left: starts[cell + 1] - starts[cell],
        });
        Self {
            columns: columns.collect(),
            is_candidate: vec![false; count],
            active: (0..count as u32).collect(),
            frame,
            starts,
            heights,
            points: by_cell,
        }
    }

    /// The heights that are left in a cell.
    fn left(&self, cell: usize) -> &[f64] {
        &self.heights[self.starts[cell] as usize..][..self.columns[cell].left as usize]
    }

    /// Takes the points from `band` below the height of each active cell on out of it,
    /// and gives it the height of the others. Those that are too low then are done: their
    /// height only falls, and is below that of every cell that can be a candidate.
    fn measure(&mut self, parameters: &Parameters, band: Option<f64>) {
        let measured = |&cell: &u32| {
            let mut left = self.left(cell as usize);
            if let Some(band) = band {
                let limit = self.columns[cell as usize].height - band;
                left = &left[..left.partition_point(|&z| z < limit)];
            }
            let height = match left.last() {
                None => f64::NEG_INFINITY,
                Some(&highest) if parameters.use_max => highest,
                Some(_) => percentile_95(left),
            };
            let column = Column {
                height,
                left: left.len() as u32,
            };
            (cell, column)
        };
        let all: Vec<(u32, Column)> = self.active.par_iter().map(measured).collect();
        self.active.clear();
        for (cell, mut column) in all {
            if column.height >= parameters.min_height {
                self.active.push(cell);
            } else {
                column.height = f64::NEG_INFINITY;
            }
            self.columns[cell as usize] = column;
        }
    }

    /// The candidates of this layer. One after the other: of equal heights one that is a
    /// candidate excludes the others.
    fn candidates(
        &mut self,
        parameters: &Parameters,
        window: &[([isize; 2], f64)],
        is_first_layer: bool,
        found: &mut Vec<Candidate>,
    ) {
        let Frame { ncols, nrows, .. } = *self.frame;
        for &cell in &self.active {
            let cell = cell as usize;
            if self.is_candidate[cell] {
                continue;
            }
            let height = self.columns[cell].height;
            let half = parameters.windows.at(height) / 2.0;
            let [row, col] = self.frame.place(cell);
            let within = window.iter().take_while(|(_, d)| *d <= half * half);
            let mut others = within.filter_map(|([down, right], _)| {
                let row = row.checked_add_signed(*down).filter(|&r| r < nrows)?;
                let col = col.checked_add_signed(*right).filter(|&c| c < ncols)?;
                Some(row * ncols + col)
            });
            let excludes = |other: usize| {
                let of = self.columns[other].height;
                of > height || of == height && self.is_candidate[other]
            };
            if others.any(excludes) {
                continue;
            }
            self.is_candidate[cell] = true;
            let [x, y] = self.frame.centre(cell);
            found.push(Candidate {
                cell: cell as u32,
                at: [x, y, height],
                is_first_layer,
                highest: self.left(cell).last().copied().unwrap_or(height),
                depth: 0.0,
                above: height,
                is_lit: false,
            });
        }
    }
}

/// The 95th percentile of sorted numbers, between the two next to it.
fn percentile_95(sorted: &[f64]) -> f64 {
    let rank = 0.95 * (sorted.len() - 1) as f64;
    let (at, part) = (rank as usize, rank.fract());
    let low = sorted[at];
    let high = if part > 0.0 { sorted[at + 1] } else { low };
    low + (high - low) * part
}

/// The cells around one whose centres are no farther than `half` from its own, the
/// nearest first, each with the square of its distance.
fn window(half: f64, frame: &Frame) -> Vec<([isize; 2], f64)> {
    let reach = |most: usize| (half / frame.res).floor().min(most as f64) as isize;
    let (down, right) = (reach(frame.nrows), reach(frame.ncols));
    let mut all = Vec::new();
    for row in -down..=down {
        for col in -right..=right {
            let square = (row * row + col * col) as f64 * frame.res * frame.res;
            if (row, col) != (0, 0) && square <= half * half {
                all.push(([row, col], square));
            }
        }
    }
    all.sort_by(|a, b| a.1.total_cmp(&b.1));
    all
}

/// What the first returns of a region say of all of it.
struct Returns {
    /// The share of those of the canopy; `None` without any first return.
    cover: Option<f64>,
    /// The radius of the column above a candidate.
    radius: f64,
}

impl Returns {
    fn new(coordinates: &Coordinates<'_>, points: &Mask, first: &FirstReturns<'_>) -> Self {
        let mut mask = points.clone();
        mask.and(first.core);
        let Some(are) = first.are else {
            return Self {
                cover: None,
                radius: COLUMN,
            };
        };
        mask.and(are);
        let all = mask.count() as f64;
        if all == 0.0 {
            return Self {
                cover: None,
                radius: COLUMN,
            };
        }
        let canopy = mask.iter().filter(|&p| coordinates.along(2, p) > CANOPY);
        let radius = (FIRST_IN_COLUMN * first.area / all / std::f64::consts::PI).sqrt();
        Self {
            cover: Some(canopy.count() as f64 / all),
            // Of a few points in a wide region it would grow beyond the buffer.
            radius: radius.clamp(LEAST_COLUMN, COLUMN),
        }
    }
}

/// The points around the candidates.
struct Columns<'a> {
    coordinates: &'a Coordinates<'a>,
    canopy: &'a Canopy<'a>,
    first: Option<&'a Mask>,
    radius: f64,
}

impl Columns<'_> {
    /// Looks at the column of a candidate.
    fn look(&self, candidate: &mut Candidate) {
        let frame = self.canopy.frame;
        let [row, col] = frame.place(candidate.cell as usize);
        // Half a cell more: a point is that far from the centre of its own.
        let reach = (self.radius / frame.res + 0.5).ceil();
        let around = |at: usize, most: usize| -> Range<usize> {
            let reach = reach.min(most as f64) as usize;
            at.saturating_sub(reach)..(at + reach + 1).min(most)
        };
        let mut highest = candidate.highest;
        let mut above = Vec::new();
        let (mut seen, mut lit) = (0_u32, 0_u32);
        for row in around(row, frame.nrows) {
            let cols = around(col, frame.ncols);
            let first = self.canopy.starts[row * frame.ncols + cols.start] as usize;
            let end = self.canopy.starts[row * frame.ncols + cols.end] as usize;
            for &point in &self.canopy.points[first..end] {
                let [x, y, z] = self.coordinates.at(point as usize);
                let (dx, dy) = (x - candidate.at[0], y - candidate.at[1]);
                let square = dx * dx + dy * dy;
                if square > self.radius * self.radius {
                    continue;
                }
                highest = highest.max(z);
                if z > candidate.highest {
                    above.push(z);
                }
                if square <= NEAR * NEAR && (z - candidate.highest).abs() <= BAND {
                    seen += 1;
                    let is_first = self.first.is_some_and(|m| m.contains(point as usize));
                    lit += u32::from(is_first);
                }
            }
        }
        candidate.depth = highest - candidate.at[2];
        above.sort_unstable_by(f64::total_cmp);
        candidate.above = above.iter().fold(candidate.highest, |top, &z| {
            // Once there is a gap, all that comes is above it.
            if z - top > GAP { top } else { z }
        });
        candidate.is_lit = seen > 0 && f64::from(lit) / f64::from(seen) >= LIT;
    }
}

/// The candidates that are trees, the highest first.
fn chosen(
    mut candidates: Vec<Candidate>,
    frame: &Frame,
    parameters: &Parameters,
    is_closed: bool,
) -> Vec<Candidate> {
    candidates.sort_unstable_by(|a, b| {
        let by_height = b.at[2].total_cmp(&a.at[2]);
        let by_x = || a.at[0].total_cmp(&b.at[0]);
        by_height
            .then_with(by_x)
            .then_with(|| a.at[1].total_cmp(&b.at[1]))
    });
    let near = parameters.depth.near_2d;
    let is_even = is_closed && near > 0.0;
    let (flat, space) = (parameters.dist_2d.powi(2), parameters.dist_3d.powi(2));
    let excludes = |tree: &Candidate, other: &Candidate| {
        // By the cells, since the centres are rounded.
        let square = frame.square(tree.cell as usize, other.cell as usize);
        let dz = tree.at[2] - other.at[2];
        match is_even {
            true => square < near * near,
            false => square < flat || square + dz * dz < space,
        }
    };
    // Those that exclude each other are in squares that touch.
    let side = parameters.dist_2d.max(parameters.dist_3d).max(near);
    let square = |of: &Candidate| {
        let place = frame.place(of.cell as usize);
        place.map(|at| (at as f64 * frame.res / side).floor() as i64)
    };
    let mut by_square: HashMap<[i64; 2], Vec<u32>> = HashMap::new();
    let mut trees: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        let [x, y] = square(&candidate);
        let is_exempt = is_closed && !is_even && candidate.is_first_layer;
        let is_near = || {
            let all = (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| [x + dx, y + dy]));
            let mut trees_near = all.filter_map(|square| by_square.get(&square)).flatten();
            trees_near.any(|&tree| excludes(&trees[tree as usize], &candidate))
        };
        if is_exempt || !is_near() {
            by_square
                .entry([x, y])
                .or_default()
                .push(trees.len() as u32);
            trees.push(candidate);
        }
    }
    trees
}
