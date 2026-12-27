//! The crowns of trees in a raster of heights, grown from a seed for each (FX-33,
//! ST-32).
//!
//! After Dalponte and Coomes (2016), Tree-centric mapping of forest carbon density
//! from airborne laser scanning and hyperspectral data, Methods in Ecology and
//! Evolution 7, 1236-1245. The rule, its order and its arithmetic are ported from lasR
//! (GPL-3.0), commit `c16f7aa9` (`v0.23`): `LASRregiongrowing::process` in
//! `src/LASRstages/regiongrowing.cpp`. What differs is said at [`grow`].

use std::fmt;

use lasrust_core::Cell;

use crate::cells::Cells;

/// The label of a cell that is in no crown.
pub const NONE: u32 = u32::MAX;

/// The top of a tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seed {
    /// Its X, in the unit of the centres of the cells.
    pub x: f64,
    /// Its Y.
    pub y: f64,
    /// Its height, in the unit of the cells. It need not be that of its cell.
    pub height: f64,
    /// The cell of its place, counted from the first of the raster that is given;
    /// `None`, or a cell that the raster does not have, for a seed outside.
    pub cell: Option<Cell>,
}

/// The parameters of [`grow`], named as those of the stage. The default is that of
/// lasR.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parameters {
    /// Only cells above this height join a crown.
    pub th_tree: f64,
    /// The share of the height of the seed of the first limit.
    pub th_seed: f64,
    /// The share of the mean height of the crown of the second limit.
    pub th_cr: f64,
    /// The largest diameter of a crown, in the unit of the coordinates.
    pub max_cr: f64,
}

impl Default for Parameters {
    fn default() -> Self {
        Self {
            th_tree: 2.0,
            th_seed: 0.45,
            th_cr: 0.55,
            max_cr: 20.0,
        }
    }
}

impl Parameters {
    /// That the parameters are numbers, all but `th_tree` finite, and `max_cr` not
    /// below 0.
    pub fn check(&self) -> Result<(), Error> {
        let Self {
            th_tree,
            th_seed,
            th_cr,
            max_cr,
        } = *self;
        for (parameter, value, holds) in [
            ("th_tree", th_tree, !th_tree.is_nan()),
            ("th_seed", th_seed, th_seed.is_finite()),
            ("th_cr", th_cr, th_cr.is_finite()),
            ("max_cr", max_cr, max_cr.is_finite() && max_cr >= 0.0),
        ] {
            if !holds {
                return Err(Error::Parameter { parameter, value });
            }
        }
        Ok(())
    }
}

/// Why there are no crowns.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// A parameter that makes no sense.
    Parameter {
        /// Its name.
        parameter: &'static str,
        /// Its value.
        value: f64,
    },
    /// There is not one X for each column and one Y for each row.
    Centres {
        /// How many X and Y there are.
        centres: [usize; 2],
        /// The columns and rows of the raster.
        raster: [usize; 2],
    },
    /// More seeds than labels.
    Seeds {
        /// How many there are.
        seeds: usize,
    },
    /// The caller asked to stop.
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parameter {
                parameter: "max_cr",
                value,
            } => write!(f, "max_cr is {value}, not a finite number of at least 0"),
            Self::Parameter {
                parameter: "th_tree",
                value,
            } => write!(f, "th_tree is {value}, not a number"),
            Self::Parameter { parameter, value } => {
                write!(f, "{parameter} is {value}, not a finite number")
            }
            Self::Centres {
                centres: [x, y],
                raster: [ncols, nrows],
            } => write!(
                f,
                "{x} columns and {y} rows have a centre, of a raster of {ncols} columns and \
                 {nrows} rows"
            ),
            Self::Seeds { seeds } => write!(
                f,
                "{seeds} trees are more than the {NONE} whose crowns one raster can hold"
            ),
            Self::Stopped => f.write_str("the growth of the crowns was stopped"),
        }
    }
}

impl std::error::Error for Error {}

/// What [`grow`] finds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Crowns {
    /// For each cell, in the order of the raster, the seed whose crown it is in, by its
    /// place in the list from 0, or [`NONE`].
    pub labels: Vec<u32>,
    /// The seeds without a crown, in the order of the list: another has their cell, or it
    /// has no data, or it is not in the raster, or their height is not a finite number.
    pub without: Vec<u32>,
}

/// The crown of each seed. `x` holds the X of the centre of each column and `y` the Y of
/// that of each row, so that cells need not be square.
///
/// A crown begins with the cell of its seed, whatever its height. In rounds, the crowns
/// are gone over in the order of the cells of their seeds, row by row from the first, and
/// in each crown the cells that it had when its turn came, in the order in which they
/// joined. Of each such cell the neighbours in the row before, to the left, to the right
/// and in the row after, in this order, join when they have data, are in no crown, and
///
/// - are above `th_tree`;
/// - are above the lower of `th_seed` times the height of the seed and `th_cr` times the
///   mean of the cells of the crown, taken before the four are looked at. The
///   documentation of lasR asks for both, its code and this one for either (V387);
/// - are not above 1.05 times the height of the seed;
/// - have their centre nearer to the place of the seed than half of `max_cr`.
///
/// It ends with a round in which no cell joined.
///
/// Differences from lasR:
///
/// - Of several seeds in one cell the highest has the crown, and of equal ones the first
///   in the list, which is all that the order of the list decides. lasR takes the last
///   (V389).
/// - A seed whose cell has no data, or is not in the raster, has no crown (V440).
/// - An infinite height is no data, and a seed whose height is not a finite number has no
///   crown (V441).
/// - The squares of the two distances are compared as `f32`, that of the limit less a
///   millionth of itself, so that a cell at the limit is outside whatever the last bits
///   of its centre are, which differ between the chunks of a run. lasR rounds the centres
///   to 1/10000 of the unit instead (V442).
///
/// One crown depends on the one before it, so that all is done on the thread of the
/// caller, and no number of threads changes it (EN-40). `stop` is asked every few
/// milliseconds whether to give up (EN-45); with a seed in each of 4 million cells the
/// longest wait was some 50 ms, for what is allocated and freed.
///
/// It takes at most [`bytes`] of memory.
///
/// # Errors
///
/// [`Error::Stopped`] when `stop` said so. Any other [`Error`] comes before anything is
/// allocated.
pub fn grow(
    cells: &Cells<'_>,
    [x, y]: [&[f64]; 2],
    seeds: &[Seed],
    parameters: &Parameters,
    stop: &dyn Fn() -> bool,
) -> Result<Crowns, Error> {
    parameters.check()?;
    let raster = [cells.ncols(), cells.nrows()];
    if [x.len(), y.len()] != raster {
        return Err(Error::Centres {
            centres: [x.len(), y.len()],
            raster,
        });
    }
    if !fit(seeds.len()) {
        return Err(Error::Seeds { seeds: seeds.len() });
    }
    let mut asking = Asking { stop, steps: 0 };
    asking.step()?;

    let mut raster = Raster {
        cells,
        x,
        y,
        labels: vec![NONE; cells.values().len()],
        parameters,
        // By more than the rounding of the centres and to `f32`.
        square: ((parameters.max_cr / 2.0).powi(2) * (1.0 - 1e-6)) as f32,
    };
    let (mut regions, without) = plant(&mut raster, seeds, &mut asking)?;
    // A region that no cell joined is done: its limits change with its cells alone, and
    // its neighbours can only become those of another.
    while !regions.is_empty() {
        let mut failed = None;
        regions.retain_mut(|region| {
            failed.is_none()
                && region
                    .grow(&mut raster, seeds, &mut asking)
                    .unwrap_or_else(|error| {
                        failed = Some(error);
                        false
                    })
        });
        if let Some(error) = failed {
            return Err(error);
        }
    }
    Ok(Crowns {
        labels: raster.labels,
        without,
    })
}

/// The most memory that [`grow`] takes for a raster and a list of seeds, with its result:
/// 40 bytes for each cell, 12 for each seed and 104 for each that can have a crown, of
/// which a cell has one. Without a crown of most of the raster it
/// takes much less, 4 bytes for each cell and those in the borders of the crowns.
pub fn bytes(cells: usize, seeds: usize) -> u64 {
    // A label, and 12 bytes for a cell in a border, in a list that has room for twice as
    // many, or for four, and that is copied when it grows. A region, and a place in the
    // list of the seeds without one, which is copied too.
    const { assert!(size_of::<Region>() <= 56 && size_of::<Edge>() <= 12) };
    (cells as u64)
        .saturating_mul(4 + 12 + 2 * 12)
        .saturating_add((seeds.min(cells) as u64).saturating_mul(56 + 4 * 12))
        .saturating_add((seeds as u64).saturating_mul(3 * 4))
}

/// Whether this many seeds have a label each that is not [`NONE`].
fn fit(seeds: usize) -> bool {
    u32::try_from(seeds).is_ok()
}

/// Asks from time to time whether to stop.
struct Asking<'a> {
    stop: &'a dyn Fn() -> bool,
    steps: u32,
}

impl Asking<'_> {
    /// The steps after which it asks, a fraction of a millisecond.
    const STEPS: u32 = 1 << 14;

    /// Asks in the first of so many steps.
    #[inline]
    fn step(&mut self) -> Result<(), Error> {
        if self.steps == 0 {
            if (self.stop)() {
                return Err(Error::Stopped);
            }
            self.steps = Self::STEPS;
        }
        self.steps -= 1;
        Ok(())
    }
}

/// The heights, and whose each cell is.
struct Raster<'a> {
    cells: &'a Cells<'a>,
    x: &'a [f64],
    y: &'a [f64],
    labels: Vec<u32>,
    parameters: &'a Parameters,
    /// That of half of `max_cr`.
    square: f32,
}

impl Raster<'_> {
    fn index(&self, cell: Cell) -> usize {
        cell.row as usize * self.cells.ncols() + cell.col as usize
    }

    /// The height of a cell with data.
    #[inline]
    fn height(&self, index: usize) -> Option<f32> {
        let value = self.cells.values()[index];
        (self.cells.is_data(value) && value.is_finite()).then_some(value)
    }

    /// The neighbours of a cell that the raster has: north, west, east and south.
    #[inline]
    fn beside(&self, cell: Cell) -> impl Iterator<Item = Cell> + use<> {
        let Cell { row, col } = cell;
        let (nrows, ncols) = (self.cells.nrows(), self.cells.ncols());
        [
            (row > 0).then(|| Cell { row: row - 1, col }),
            (col > 0).then(|| Cell { row, col: col - 1 }),
            (col as usize + 1 < ncols).then(|| Cell { row, col: col + 1 }),
            (row as usize + 1 < nrows).then(|| Cell { row: row + 1, col }),
        ]
        .into_iter()
        .flatten()
    }

    /// Whether the centre of a cell is nearer to a seed than half of `max_cr`.
    #[inline]
    fn is_near(&self, cell: Cell, seed: &Seed) -> bool {
        let x = self.x[cell.col as usize] - seed.x;
        let y = self.y[cell.row as usize] - seed.y;
        ((x * x + y * y) as f32) < self.square
    }
}

/// The region of each seed that has one, in the order of their cells, and the seeds
/// without.
fn plant(
    raster: &mut Raster<'_>,
    seeds: &[Seed],
    asking: &mut Asking<'_>,
) -> Result<(Vec<Region>, Vec<u32>), Error> {
    let (nrows, ncols) = (raster.cells.nrows(), raster.cells.ncols());
    let own = |raster: &Raster<'_>, seed: &Seed| {
        let inside = |c: &Cell| (c.row as usize) < nrows && (c.col as usize) < ncols;
        let cell = seed.cell.filter(inside).filter(|_| seed.height.is_finite());
        let index = cell.map(|cell| raster.index(cell));
        index.filter(|&index| raster.height(index).is_some())
    };
    // All seeds have a label (`fit`).
    for (label, seed) in (0u32..).zip(seeds) {
        asking.step()?;
        let Some(index) = own(raster, seed) else {
            continue;
        };
        let of = &mut raster.labels[index];
        if *of == NONE || seeds[*of as usize].height < seed.height {
            *of = label;
        }
    }
    let mut without = Vec::new();
    for (label, seed) in (0u32..).zip(seeds) {
        asking.step()?;
        if own(raster, seed).is_none_or(|index| raster.labels[index] != label) {
            without.push(label);
        }
    }
    // In the order of their cells.
    let mut regions = Vec::with_capacity(seeds.len() - without.len());
    for (index, &label) in raster.labels.iter().enumerate() {
        asking.step()?;
        if label != NONE
            && let Some(height) = raster.height(index)
        {
            let cell = seeds[label as usize].cell;
            regions.extend(cell.map(|cell| Region::new(label, cell, height)));
        }
    }
    Ok((regions, without))
}

/// A cell of a crown that may have a neighbour that can still join.
#[derive(Clone, Copy)]
struct Edge {
    cell: Cell,
    /// None of these neighbours is higher. An infinity when they were not looked at.
    highest: f32,
}

impl Edge {
    /// One that joins.
    fn new(cell: Cell) -> Self {
        Self {
            cell,
            highest: f32::INFINITY,
        }
    }
}

/// A crown as it grows.
struct Region {
    /// The place of its seed in the list.
    label: u32,
    /// How many cells it has.
    count: u64,
    /// The sum of their heights.
    sum: f64,
    /// Its border, in the order in which the cells joined: first those that were looked at
    /// before, which have a neighbour that was too low then, and after them those that
    /// joined since.
    border: Vec<Edge>,
    /// How many were looked at before.
    looked: usize,
    /// The highest of any of these.
    highest: f32,
}

impl Region {
    fn new(label: u32, cell: Cell, height: f32) -> Self {
        Self {
            label,
            count: 1,
            sum: f64::from(height),
            border: vec![Edge::new(cell)],
            looked: 0,
            highest: f32::NEG_INFINITY,
        }
    }

    /// Lets the neighbours of its cells join. Whether one did.
    fn grow(
        &mut self,
        raster: &mut Raster<'_>,
        seeds: &[Seed],
        asking: &mut Asking<'_>,
    ) -> Result<bool, Error> {
        let seed = &seeds[self.label as usize];
        let &Parameters {
            th_tree,
            th_seed,
            th_cr,
            ..
        } = raster.parameters;
        let of_seed = seed.height * th_seed;
        let limit = |sum: f64, count: u64| of_seed.min(sum / count as f64 * th_cr);
        let top = seed.height + seed.height * 0.05;

        let had = self.border.len();
        // What was too low can join when the limit has fallen, and that it does with a cell
        // that joins alone.
        if f64::from(self.highest) > limit(self.sum, self.count) {
            self.looked = 0;
            self.highest = f32::NEG_INFINITY;
        }
        for at in self.looked..had {
            asking.step()?;
            let Edge { cell, mut highest } = self.border[at];
            let limit = limit(self.sum, self.count);
            if f64::from(highest) > limit {
                highest = f32::NEG_INFINITY;
                for next in raster.beside(cell) {
                    let index = raster.index(next);
                    if raster.labels[index] != NONE {
                        continue;
                    }
                    let Some(value) = raster.height(index) else {
                        continue;
                    };
                    let height = f64::from(value);
                    if !(height > th_tree && height <= top && raster.is_near(next, seed)) {
                        continue;
                    }
                    if height > limit {
                        raster.labels[index] = self.label;
                        self.border.push(Edge::new(next));
                        self.count += 1;
                        self.sum += height;
                    } else {
                        highest = highest.max(value);
                    }
                }
                if highest == f32::NEG_INFINITY {
                    continue;
                }
            }
            self.highest = self.highest.max(highest);
            self.border[self.looked] = Edge { cell, highest };
            self.looked += 1;
        }
        // Those that joined move up behind the ones that are kept.
        let joined = self.border.len() > had;
        self.border.drain(self.looked..had);
        Ok(joined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_seed_has_a_label_that_is_not_none() {
        assert!(fit(u32::MAX as usize));
        #[cfg(target_pointer_width = "64")]
        assert!(!fit(u32::MAX as usize + 1));
    }
}
