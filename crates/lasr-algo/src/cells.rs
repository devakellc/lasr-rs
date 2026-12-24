//! The voxels and the cells of points, and the points of each: what the
//! kernels of [`sampling`](crate::sampling), [`isolated`](crate::isolated) and
//! [`sorting`](crate::sorting) work on.
//!
//! Voxels and cells lie on whole multiples of their size, as lasR's do
//! (DM-28), and are numbered from the origin of the coordinates, not from the
//! box of the points. A point is so in the same voxel whatever chunk reads it,
//! and no point is outside.
//!
//! Points are put together by sorting the numbers of their cells, so that the
//! memory goes by the points and never by the box: 16 or 32 bytes a point
//! while they are sorted, then 4 a point and 4 a cell.

use std::fmt;
use std::ops::Range;

use lasr_core::PointCloud;
use lasr_core::attribute::Scaling;
use rayon::prelude::*;

use crate::mask::Mask;
use crate::removal::WORK;

/// The coordinates of the points of a cloud: stored integers, and the scale
/// and offset that make `offset + scale × stored` of them (DM-13).
///
/// A run that knows the coordinates of the source (DM-16) gives those here;
/// those of the cloud are converted to the scale of the chunk (DM-14).
#[derive(Clone, Copy, Debug)]
pub struct Coordinates<'a> {
    stored: [&'a [i32]; 3],
    scaling: [Scaling; 3],
}

impl<'a> Coordinates<'a> {
    /// The coordinates X, Y and Z.
    ///
    /// # Panics
    ///
    /// When the three are not of the same length, or have more than
    /// [`MAX_POINTS`](lasr_core::cloud::MAX_POINTS) points (DM-12).
    pub fn new(stored: [&'a [i32]; 3], scaling: [Scaling; 3]) -> Self {
        let len = stored[0].len();
        assert!(
            stored.iter().all(|axis| axis.len() == len),
            "coordinates of different lengths"
        );
        assert!(u32::try_from(len).is_ok(), "more points than a cloud holds");
        Self { stored, scaling }
    }

    /// Those of a cloud.
    pub fn of(cloud: &'a PointCloud) -> Self {
        Self::new(
            [cloud.x(), cloud.y(), cloud.z()],
            cloud.schema().coordinates(),
        )
    }

    /// The number of points.
    pub fn len(&self) -> usize {
        self.stored[0].len()
    }

    /// Whether there is no point.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// X, Y and Z of a point.
    ///
    /// # Panics
    ///
    /// When there is no such point.
    #[inline]
    pub fn at(&self, point: usize) -> [f64; 3] {
        [0, 1, 2].map(|axis| self.along(axis, point))
    }

    #[inline]
    pub(crate) fn along(&self, axis: usize, point: usize) -> f64 {
        self.scaling[axis].coordinate(self.stored[axis][point])
    }

    /// The least and the greatest coordinate on each axis of the points of a
    /// mask; `None` when it has none.
    fn bounds(&self, points: &Mask) -> Option<[[f64; 2]; 3]> {
        assert_eq!(points.len(), self.len(), "the mask of another cloud");
        let of_block = |start: usize| {
            let len = WORK.min(self.len() - start);
            let mut bounds = [[i32::MAX, i32::MIN]; 3];
            for ([low, high], stored) in bounds.iter_mut().zip(self.stored) {
                let stored = &stored[start..start + len];
                for i in points.iter_block(start, len) {
                    *low = stored[i].min(*low);
                    *high = stored[i].max(*high);
                }
            }
            bounds
        };
        let joined = (0..self.len().div_ceil(WORK))
            .into_par_iter()
            .map(|block| of_block(block * WORK))
            .reduce(
                || [[i32::MAX, i32::MIN]; 3],
                |a, b| [0, 1, 2].map(|i| [a[i][0].min(b[i][0]), a[i][1].max(b[i][1])]),
            );
        if joined[0][0] > joined[0][1] {
            return None;
        }
        Some([0, 1, 2].map(|axis| {
            let [a, b] = joined[axis].map(|stored| self.scaling[axis].coordinate(stored));
            // A negative scale turns them round.
            [a.min(b), a.max(b)]
        }))
    }
}

/// Why points cannot be put into voxels or cells.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum CellError {
    /// A size of a voxel or a cell, or a distance, that is not a finite number
    /// above 0, or whose square is not one.
    Size {
        /// The size.
        size: f64,
    },
    /// Coordinates so large beside the size that `f64` does not tell the
    /// voxels apart, or beyond `f64`.
    TooFine {
        /// The size.
        size: f64,
        /// The coordinate farthest from 0.
        coordinate: f64,
    },
    /// More than 2³⁰ points in more voxels than can be numbered beside them.
    TooMany,
}

impl fmt::Display for CellError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Size { size } => {
                write!(
                    f,
                    "a resolution or distance must be a number above 0, not {size}"
                )
            }
            Self::TooFine { size, coordinate } => write!(
                f,
                "the resolution {size} is too fine for coordinates as large as {coordinate}: \
                 cells that small cannot be told apart"
            ),
            Self::TooMany => f.write_str("too many points in too many voxels to number them"),
        }
    }
}

impl std::error::Error for CellError {}

/// Checks a size of voxels or cells.
pub(crate) fn check_size(size: f64) -> Result<(), CellError> {
    if size.is_finite() && size > 0.0 {
        Ok(())
    } else {
        Err(CellError::Size { size })
    }
}

/// The largest number of a voxel: beyond it, the snap of [`Axis::number`]
/// would take a good part of a voxel.
const MOST: f64 = (1u64 << 40) as f64;

/// The voxels along one axis.
#[derive(Clone, Copy, Debug)]
struct Axis {
    /// Which coordinate, 0 to 2.
    of: usize,
    /// The size of a voxel, negative when they count down.
    size: f64,
    origin: f64,
    /// Whether a point within the rounding of a side is on it.
    snaps: bool,
}

impl Axis {
    /// The number of the voxel of a coordinate: a whole number. It never
    /// falls, or never rises, as the coordinate rises.
    #[inline]
    fn number(&self, coordinate: f64) -> f64 {
        let q = (coordinate - self.origin) / self.size;
        // `floor`, which is a call on processors without SSE 4.1. Beyond i64 the
        // conversion saturates, and `group` refuses the number.
        let whole = q as i64 as f64;
        let floor = if whole > q { whole - 1.0 } else { whole };
        // The 1e-6 of DM-29, and no less than the error of the coordinate, of
        // the size and of the quotient, which is more beyond 5 × 10⁸ voxels.
        let snap = f64::max(1e-6, q.abs() * (8.0 * f64::EPSILON));
        if self.snaps && floor + 1.0 - q < snap {
            floor + 1.0
        } else {
            floor
        }
    }
}

/// Voxels or cells: how the points are put together.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lattice {
    /// The axes from the one that orders the cells first to the one along
    /// which they follow each other.
    axes: [Option<Axis>; 3],
}

impl Lattice {
    /// Voxels of these sizes along X, Y and Z, on whole multiples of them. A
    /// point on a side is in the voxel above it.
    pub fn voxels(sizes: [f64; 3]) -> Result<Self, CellError> {
        sizes.into_iter().try_for_each(check_size)?;
        Ok(Self {
            axes: [2, 1, 0].map(|of| {
                Some(Axis {
                    of,
                    size: sizes[of],
                    origin: 0.0,
                    snaps: true,
                })
            }),
        })
    }

    /// The cells of DM-28 and DM-29: rows from the north, and columns from the
    /// west in each. A point on a line is in the cell east or south of it.
    pub fn cells(size: f64) -> Result<Self, CellError> {
        check_size(size)?;
        let axis = |of, size| {
            Some(Axis {
                of,
                size,
                origin: 0.0,
                snaps: true,
            })
        };
        Ok(Self {
            axes: [None, axis(1, -size), axis(0, size)],
        })
    }

    /// Voxels in which any two points nearer to each other than `distance` are
    /// in the same or in two that touch. They have the size of the distance, or
    /// a little more, and at most 2³⁰ of them span the points along an axis.
    pub fn neighbourhoods(distance: f64, coordinates: &Coordinates, points: &Mask) -> Self {
        let bounds = coordinates.bounds(points).unwrap_or_default();
        Self {
            axes: [2, 1, 0].map(|of| {
                let [low, high] = bounds[of];
                Some(Axis {
                    of,
                    // The numbers are off by 2⁻²² at most: less than 10⁻⁴.
                    size: f64::max(distance * 1.0001, (high - low) / (1u64 << 30) as f64),
                    origin: low,
                    snaps: false,
                })
            }),
        }
    }

    fn numbers(&self, coordinates: &Coordinates, point: usize) -> [i64; 3] {
        self.axes.map(|axis| {
            axis.map_or(0, |axis| {
                axis.number(coordinates.along(axis.of, point)) as i64
            })
        })
    }
}

/// The points of each voxel or cell that holds some. The cells are in their
/// order, those of [`Lattice::cells`] row by row from the north, and the points
/// of each in the order of the cloud.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Cells {
    pub points: Vec<u32>,
    /// Where the points of each cell start, and at last their number.
    pub starts: Vec<u32>,
}

impl Cells {
    /// Puts the points of a mask together.
    pub fn of(
        lattice: &Lattice,
        coordinates: &Coordinates,
        points: &Mask,
    ) -> Result<Self, CellError> {
        Ok(group(lattice, coordinates, points, false, u64::BITS)?.0)
    }

    /// The same, and which cells touch each.
    pub fn with_neighbours(
        lattice: &Lattice,
        coordinates: &Coordinates,
        points: &Mask,
    ) -> Result<(Self, Vec<Neighbours>), CellError> {
        group(lattice, coordinates, points, true, u64::BITS)
    }

    /// The number of cells.
    pub fn len(&self) -> usize {
        self.starts.len() - 1
    }

    /// Where the points of a cell are in `points`.
    #[inline]
    pub fn range(&self, cell: usize) -> Range<usize> {
        self.starts[cell] as usize..self.starts[cell + 1] as usize
    }
}

/// The cells that touch a cell, itself included: nine runs of at most three,
/// one for each row of voxels, of cells whose numbers follow each other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Neighbours {
    first: [u32; 9],
    /// Two bits a run.
    lengths: u32,
}

impl Neighbours {
    /// The cells, those of the nearer rows first.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        [4, 1, 3, 5, 7, 0, 2, 6, 8].into_iter().flat_map(|run| {
            let first = self.first[run];
            let length = self.lengths >> (2 * run) & 3;
            (first..first + length).map(|cell| cell as usize)
        })
    }
}

/// The number of a cell beside the number of a point, in one word: words in
/// order are cells in order, and the points of each in order.
trait Word: Copy + Ord + Send + Sync + Default {
    /// Of the numbers on the three axes, each of so many bits.
    fn new(numbers: [u64; 3], bits: [u32; 3], point: u32, point_bits: u32) -> Self;
    /// The number of the cell alone.
    fn cell(self, point_bits: u32) -> Self;
    /// The number that lies so far from this one.
    fn beside(self, by: i128) -> Self;
    fn point(self, point_bits: u32) -> u32;
    fn same_cell(self, other: Self, point_bits: u32) -> bool;
    /// The bits from `shift` on that [`sort`] sorts by at once.
    fn digit(self, shift: u32) -> usize;
}

macro_rules! word {
    ($t:ty) => {
        impl Word for $t {
            #[inline]
            fn new(numbers: [u64; 3], bits: [u32; 3], point: u32, point_bits: u32) -> Self {
                let [a, b, c] = numbers.map(|number| number as $t);
                let cell = (a << bits[1] | b) << bits[2] | c;
                cell << point_bits | <$t>::from(point)
            }
            #[inline]
            fn cell(self, point_bits: u32) -> Self {
                self >> point_bits
            }
            #[inline]
            fn beside(self, by: i128) -> Self {
                self.wrapping_add(by as $t)
            }
            #[inline]
            fn point(self, point_bits: u32) -> u32 {
                (self & ((1 << point_bits) - 1)) as u32
            }
            #[inline]
            fn same_cell(self, other: Self, point_bits: u32) -> bool {
                (self ^ other) >> point_bits == 0
            }
            #[inline]
            fn digit(self, shift: u32) -> usize {
                (self >> shift) as usize & (DIGITS - 1)
            }
        }
    };
}
word!(u64);
word!(u128);

/// How the numbers of the voxels of three axes make one number.
struct Packing {
    /// What is taken off the number on an axis, so that the least is 1: there
    /// is a number below every voxel, and one above.
    below: [i64; 3],
    /// The numbers that are there on each axis, when there are too many
    /// between them, each with the one that stands for it: the next is 1 more
    /// when the two touch, and else 2.
    tables: Option<[Vec<(i64, i64)>; 3]>,
    bits: [u32; 3],
}

fn bits(most: u64) -> u32 {
    u64::BITS - most.leading_zeros()
}

impl Packing {
    #[inline]
    fn numbers(&self, numbers: [i64; 3]) -> [u64; 3] {
        std::array::from_fn(|axis| match &self.tables {
            None => (numbers[axis] - self.below[axis]) as u64,
            Some(tables) => {
                let table = &tables[axis];
                let place = table.partition_point(|&(number, _)| number < numbers[axis]);
                table[place].1 as u64
            }
        })
    }

    /// The differences of the packed numbers of the nine rows of voxels around
    /// one to its own, in order.
    fn rows(&self) -> [i128; 9] {
        let row = 1i128 << self.bits[2];
        let layer = row << self.bits[1];
        std::array::from_fn(|i| (i as i128 / 3 - 1) * layer + (i as i128 % 3 - 1) * row)
    }
}

/// Cuts a vector into slices of these lengths.
fn cut<T>(mut rest: &mut [T], lengths: impl Iterator<Item = usize>) -> Vec<&mut [T]> {
    lengths
        .map(|length| {
            let (piece, after) = std::mem::take(&mut rest).split_at_mut(length);
            rest = after;
            piece
        })
        .collect()
}

/// `narrow`: how many bits the narrower word has, 64; less in the tests.
fn group(
    lattice: &Lattice,
    coordinates: &Coordinates,
    points: &Mask,
    neighbours: bool,
    narrow: u32,
) -> Result<(Cells, Vec<Neighbours>), CellError> {
    let empty = Cells {
        points: Vec::new(),
        starts: vec![0],
    };
    let Some(bounds) = coordinates.bounds(points) else {
        return Ok((empty, Vec::new()));
    };
    let mut below = [0; 3];
    let mut widths = [0; 3];
    for (i, axis) in lattice.axes.iter().enumerate() {
        let Some(axis) = axis else {
            // One layer of cells, with nothing below or above it.
            (below[i], widths[i]) = (-1, 2);
            continue;
        };
        let ends = bounds[axis.of].map(|coordinate| axis.number(coordinate));
        let finite = axis.size.is_finite() && bounds[axis.of].iter().all(|end| end.is_finite());
        if !finite || ends.iter().any(|end| end.abs() > MOST) {
            let [low, high] = bounds[axis.of];
            return Err(CellError::TooFine {
                size: axis.size.abs(),
                coordinate: if low.abs() > high.abs() { low } else { high },
            });
        }
        // Exact: whole numbers of at most 40 bits.
        let [a, b] = ends.map(|end| end as i64);
        below[i] = a.min(b) - 1;
        widths[i] = a.abs_diff(b) + 2;
    }
    let mut packing = Packing {
        below,
        tables: None,
        bits: widths.map(bits),
    };
    // At least a bit: a shift by none would leave no bit for the point 0.
    let point_bits = bits(coordinates.len() as u64).max(1);
    let total = |packing: &Packing| packing.bits.iter().sum::<u32>() + point_bits;
    if total(&packing) <= narrow {
        return Ok(build::<u64>(
            lattice,
            coordinates,
            points,
            neighbours,
            &packing,
            point_bits,
        ));
    }
    if total(&packing) > 2 * narrow {
        let tables = [0, 1, 2].map(|axis| table(lattice, coordinates, points, axis));
        packing.bits = [0, 1, 2].map(|axis| {
            let last = tables[axis].last().map_or(0, |&(_, last)| last);
            bits(last as u64 + 1)
        });
        packing.tables = Some(tables);
        if total(&packing) > u128::BITS {
            return Err(CellError::TooMany);
        }
    }
    Ok(build::<u128>(
        lattice,
        coordinates,
        points,
        neighbours,
        &packing,
        point_bits,
    ))
}

/// The table of [`Packing`] of one axis.
fn table(
    lattice: &Lattice,
    coordinates: &Coordinates,
    points: &Mask,
    axis: usize,
) -> Vec<(i64, i64)> {
    let mut numbers: Vec<i64> = points
        .iter()
        .map(|point| lattice.numbers(coordinates, point)[axis])
        .collect();
    numbers.par_sort_unstable();
    numbers.dedup();
    let mut table = Vec::with_capacity(numbers.len());
    let mut last: Option<(i64, i64)> = None;
    for number in numbers {
        let stands = last.map_or(1, |(before, stands)| stands + (number - before).min(2));
        last = Some((number, stands));
        table.extend(last);
    }
    table
}

fn build<W: Word>(
    lattice: &Lattice,
    coordinates: &Coordinates,
    points: &Mask,
    neighbours: bool,
    packing: &Packing,
    point_bits: u32,
) -> (Cells, Vec<Neighbours>) {
    let block = |start: usize| points.iter_block(start, WORK.min(points.len() - start));
    let blocks = (0..points.len()).into_par_iter().step_by(WORK);
    let counts: Vec<usize> = blocks.map(|start| block(start).count()).collect();
    let mut words = vec![W::default(); counts.iter().sum()];
    cut(&mut words, counts.iter().copied())
        .into_par_iter()
        .enumerate()
        .for_each(|(i, out)| {
            let start = i * WORK;
            for (out, point) in out.iter_mut().zip(block(start)) {
                let point = start + point;
                let numbers = packing.numbers(lattice.numbers(coordinates, point));
                *out = W::new(numbers, packing.bits, point as u32, point_bits);
            }
        });
    let words = sort(words, point_bits, packing.bits.iter().sum());

    let is_start = |i: usize| i == 0 || !words[i].same_cell(words[i - 1], point_bits);
    let starts = |block: usize| {
        let from = block * WORK;
        (from..words.len().min(from + WORK)).filter(move |&i| is_start(i))
    };
    let blocks = words.len().div_ceil(WORK);
    let counts: Vec<usize> = (0..blocks)
        .into_par_iter()
        .map(|block| starts(block).count())
        .collect();
    let len: usize = counts.iter().sum();
    let mut cells = Cells {
        points: Vec::new(),
        starts: vec![0; len + 1],
    };
    cut(&mut cells.starts, counts.iter().copied())
        .into_par_iter()
        .enumerate()
        .for_each(|(block, out)| {
            for (out, start) in out.iter_mut().zip(starts(block)) {
                *out = start as u32;
            }
        });
    cells.starts[len] = words.len() as u32;
    let mut touching = Vec::new();
    if neighbours {
        touching = vec![Neighbours::default(); len];
        let starts = cells.starts[..len].par_iter();
        let numbers: Vec<W> = starts
            .map(|&start| words[start as usize].cell(point_bits))
            .collect();
        let rows = packing.rows();
        touching
            .par_chunks_mut(WORK)
            .enumerate()
            .for_each(|(block, out)| touch(&numbers, &rows, block * WORK, out));
    }
    cells.points = words
        .par_iter()
        .map(|word| word.point(point_bits))
        .collect();
    (cells, touching)
}

/// How many values the bits have that a pass of [`sort`] sorts by.
const DIGITS: usize = 1 << DIGIT_BITS;
const DIGIT_BITS: u32 = 11;

/// Sorts words that are in the order of their points already: by the
/// `cell_bits` bits above those of the point, some at a time from the lowest,
/// each pass leaving equal ones as they are. When these bits are many it sorts
/// by comparing, which takes no second copy. No two words are equal, so that the
/// result is one, whatever the way and the threads.
fn sort<W: Word>(mut words: Vec<W>, point_bits: u32, cell_bits: u32) -> Vec<W> {
    if cell_bits > 4 * DIGIT_BITS || words.len() < DIGITS {
        words.par_sort_unstable();
        return words;
    }
    let threads = rayon::current_num_threads();
    let block = words.len().div_ceil(2 * threads).max(WORK);
    let mut from = words;
    let mut to = vec![W::default(); from.len()];
    for shift in (point_bits..point_bits + cell_bits).step_by(DIGIT_BITS as usize) {
        let counts: Vec<Vec<usize>> = from
            .par_chunks(block)
            .map(|words| {
                let mut counts = vec![0; DIGITS];
                words.iter().for_each(|word| counts[word.digit(shift)] += 1);
                counts
            })
            .collect();
        // For each digit, a place for what each block has of it.
        let lengths = (0..DIGITS).flat_map(|digit| counts.iter().map(move |of| of[digit]));
        let mut places: Vec<Vec<&mut [W]>> = counts.iter().map(|_| Vec::new()).collect();
        for (i, place) in cut(&mut to, lengths).into_iter().enumerate() {
            places[i % counts.len()].push(place);
        }
        from.par_chunks(block)
            .zip(places)
            .for_each(|(words, mut places)| {
                for &word in words {
                    let place = &mut places[word.digit(shift)];
                    if let Some((first, rest)) = std::mem::take(place).split_first_mut() {
                        *first = word;
                        *place = rest;
                    }
                }
            });
        std::mem::swap(&mut from, &mut to);
    }
    from
}

/// The neighbours of the cells from `start` on, of all whose numbers these are,
/// in order.
fn touch<W: Word>(numbers: &[W], rows: &[i128; 9], start: usize, out: &mut [Neighbours]) {
    // The first cell of each row that is not before what is looked for. No number
    // is less than those looked for around the first cell of all: there is room
    // below every voxel.
    let least = |row: &i128, cell: usize| numbers[cell].beside(row - 1);
    let mut places = rows.map(|row| numbers.partition_point(|&n| n < least(&row, start)));
    for (i, out) in out.iter_mut().enumerate() {
        for (run, (place, row)) in places.iter_mut().zip(rows).enumerate() {
            let from = least(row, start + i);
            while numbers.get(*place).is_some_and(|&number| number < from) {
                *place += 1;
            }
            let last = from.beside(2);
            let length = numbers[*place..]
                .iter()
                .take(3)
                .take_while(|&&number| number <= last)
                .count();
            out.first[run] = *place as u32;
            out.lengths |= (length as u32) << (2 * run);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const CENTI: f64 = 0.01;

    fn scaling(scale: f64, offset: f64) -> [Scaling; 3] {
        [Scaling::new(scale, offset).unwrap(); 3]
    }

    /// A deterministic sequence (SplitMix64).
    fn below(state: &mut u64, n: u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (*state ^ (*state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n
    }

    /// Points around some places that are far from each other.
    fn clusters(n: usize, spread: u64, places: &[i32]) -> [Vec<i32>; 3] {
        let mut state = spread;
        [0, 1, 2].map(|_| {
            (0..n)
                .map(|_| {
                    let place = places[below(&mut state, places.len() as u64) as usize];
                    place.saturating_add(below(&mut state, spread) as i32)
                })
                .collect()
        })
    }

    /// The cells and what touches them, looked up in a map.
    fn by_map(
        lattice: &Lattice,
        coordinates: &Coordinates,
        points: &Mask,
    ) -> (Cells, Vec<Vec<usize>>) {
        let mut map = BTreeMap::<[i64; 3], Vec<u32>>::new();
        for point in points.iter() {
            let key = lattice.numbers(coordinates, point);
            map.entry(key).or_default().push(point as u32);
        }
        let mut cells = Cells {
            points: Vec::new(),
            starts: vec![0],
        };
        let keys: Vec<_> = map.keys().copied().collect();
        for points in map.values() {
            cells.points.extend(points);
            cells.starts.push(cells.points.len() as u32);
        }
        let around = keys.iter().map(|key| {
            let touches = |other: &[i64; 3]| (0..3).all(|i| (key[i] - other[i]).abs() <= 1);
            (0..keys.len()).filter(|&i| touches(&keys[i])).collect()
        });
        (cells, around.collect())
    }

    #[test]
    fn cells_and_their_neighbours_for_every_width_of_a_number() {
        let far = [i32::MIN, -5, 0, 1000, i32::MAX - 3000];
        for (n, spread, places) in [
            (0, 1, &far[2..3]),
            (1, 1, &far[2..3]),
            (900, 1, &far[2..3]),
            (900, 700, &far[1..3]),
            (900, 1500, &far[..]),
            (WORK * 2 + 3, 1200, &far[2..3]),
        ] {
            let stored = clusters(n, spread, places);
            let coordinates = Coordinates::new([0, 1, 2].map(|i| &*stored[i]), scaling(CENTI, 0.0));
            let lattices = [
                Lattice::voxels([1.0, 1.5, 3.0]).unwrap(),
                Lattice::cells(1.0).unwrap(),
            ];
            for lattice in lattices {
                for points in [
                    Mask::all(n),
                    Mask::from_fn(n, |i| i % 3 == 1),
                    Mask::none(n),
                ] {
                    let (cells, around) = by_map(&lattice, &coordinates, &points);
                    // 64 bits; 128; and too few for the numbers as they are.
                    for narrow in [64, 48, 30] {
                        let (found, touching) =
                            group(&lattice, &coordinates, &points, true, narrow).unwrap();
                        assert_eq!(found, cells, "{n} {spread} {narrow}");
                        assert_eq!(found.len(), around.len());
                        for (touching, around) in touching.iter().zip(&around) {
                            let mut touching: Vec<_> = touching.iter().collect();
                            touching.sort_unstable();
                            assert_eq!(&touching, around, "{narrow}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_voxel_of_a_point_on_a_side_far_away_or_below_0() {
        let number = |coordinate: f64, size: f64| {
            let axis = Lattice::voxels([size; 3]).unwrap().axes[2].unwrap();
            axis.number(coordinate)
        };
        assert_eq!(
            [0.0, 0.99, 1.0, -0.01, -1.0].map(|v| number(v, 1.0)),
            [0.0, 0.0, 1.0, -1.0, -1.0]
        );
        // 0.3 / 0.1 is 2.9999999999999996.
        assert_eq!(number(0.3, 0.1), 3.0);
        assert_eq!(number(-0.3, 0.1), -3.0);
        assert_eq!(number(0.299, 0.1), 2.0);
        // Every step of 0.001 around 10⁷, each a voxel of its own.
        let step = Scaling::new(0.001, 10_000_000.0).unwrap();
        for stored in -2000..2000 {
            assert_eq!(
                number(step.coordinate(stored), 0.001),
                1e10 + f64::from(stored)
            );
        }
        // From the north: a line belongs to the cell south of it.
        let row = Lattice::cells(1.0).unwrap().axes[1].unwrap();
        assert_eq!(
            [2.0, 1.99, 0.0, -0.5].map(|y| row.number(y)),
            [-2.0, -2.0, 0.0, 0.0]
        );
        assert_eq!(row.number(2.01), -3.0);
    }

    #[test]
    fn sizes_and_coordinates_that_make_no_voxels() {
        for size in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(matches!(
                Lattice::voxels([1.0, 1.0, size]),
                Err(CellError::Size { .. })
            ));
            assert!(matches!(Lattice::cells(size), Err(CellError::Size { .. })));
        }
        let stored = [0, i32::MAX];
        let of = |scale, offset| {
            let coordinates = Coordinates::new([&stored; 3], scaling(scale, offset));
            Cells::of(&Lattice::cells(1.0).unwrap(), &coordinates, &Mask::all(2))
        };
        assert_eq!(of(100.0, -1e11).unwrap().len(), 2);
        let error = of(1e4, 0.0).unwrap_err();
        assert!(error.to_string().contains("too fine"), "{error}");
        // Beyond f64.
        assert!(matches!(of(1e300, 0.0), Err(CellError::TooFine { .. })));
        // A point that is not asked for does not matter.
        let coordinates = Coordinates::new([&stored; 3], scaling(1e300, 0.0));
        let first = Mask::from_fn(2, |i| i == 0);
        let cells = Cells::of(&Lattice::cells(1.0).unwrap(), &coordinates, &first).unwrap();
        assert_eq!(cells.points, [0]);
    }
}
