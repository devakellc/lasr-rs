//! The overviews of a raster (IO-60): how large they are, and their cells, by the
//! methods of GDAL with the order of its sums, so that they have its values to the bit.
//!
//! After GDAL 3.8.4 (MIT; see `THIRD_PARTY.md`): `gcore/overview.cpp`, the kernels of
//! `alg/gdalwarpkernel.cpp` and the sizes of `frmts/gtiff/cogdriver.cpp`.

use std::f64::consts::PI;
use std::ops::Range;

use lasrust_core::NODATA;
use lasrust_core::raster::TILE_SIZE;

/// How the cells of an overview are made of those of the next larger image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Resampling {
    /// The value of one of the cells.
    Nearest,
    /// Weights that fall in a line.
    #[default]
    Bilinear,
    /// Cubic convolution, whose weights are negative far from the centre.
    Cubic,
    /// The cubic B-spline.
    CubicSpline,
    /// A windowed sinc over three cells on each side, also with negative weights.
    Lanczos,
    /// The mean of the cells below, by the part of each that is covered.
    Average,
    /// The value that most of the cells below have.
    Mode,
}

/// How many cells the weights reach where nothing is made smaller, and a weight by its
/// distance.
type Kernel = (f64, fn(f64) -> f64);

impl Resampling {
    /// All of them, in the order in which lasR names them.
    pub const ALL: [Self; 7] = [
        Self::Nearest,
        Self::Bilinear,
        Self::Cubic,
        Self::CubicSpline,
        Self::Lanczos,
        Self::Average,
        Self::Mode,
    ];

    /// Its name in a pipeline.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Nearest => "nearest",
            Self::Bilinear => "bilinear",
            Self::Cubic => "cubic",
            Self::CubicSpline => "cubicspline",
            Self::Lanczos => "lanczos",
            Self::Average => "average",
            Self::Mode => "mode",
        }
    }

    /// The one of a name, in capitals or not.
    pub fn from_name(name: &str) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|one| one.name().eq_ignore_ascii_case(name))
    }

    /// The kernel of a method that has one.
    fn kernel(self) -> Option<Kernel> {
        Some(match self {
            Self::Bilinear => (1.0, |x| (1.0 - x.abs()).max(0.0)),
            Self::Cubic => (2.0, cubic),
            Self::CubicSpline => (2.0, spline),
            Self::Lanczos => (3.0, lanczos),
            Self::Nearest | Self::Average | Self::Mode => return None,
        })
    }

    /// With such weights a mean of few cells can lie far from all of them.
    const fn has_negative_weights(self) -> bool {
        matches!(self, Self::Cubic | Self::Lanczos)
    }
}

fn cubic(x: f64) -> f64 {
    let far = x.abs();
    if far <= 1.0 {
        x * x * (1.5 * far - 2.5) + 1.0
    } else if far <= 2.0 {
        x * x * (-0.5 * far + 2.5) - 4.0 * far + 2.0
    } else {
        0.0
    }
}

/// Six times the B-spline: only the proportions count.
fn spline(x: f64) -> f64 {
    let [before2, before, after] = [x + 2.0, x + 1.0, x - 1.0];
    if before2 <= 0.0 {
        return 0.0;
    }
    let mut sum = 0.0;
    if before > 0.0 {
        if x > 0.0 {
            if after > 0.0 {
                sum = -4.0 * after * after * after;
            }
            sum += 6.0 * x * x * x;
        }
        sum += -4.0 * before * before * before;
    }
    sum + before2 * before2 * before2
}

fn lanczos(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    let x = PI * x;
    let third = x / 3.0;
    sine(x) * sine(third) / (x * third)
}

/// The sine of an angle of up to some turns, computed with twice the digits of an `f64`
/// and then rounded. The libraries of the systems end in another bit at times, that of
/// Linux in two of a thousand, and with their sines the files would not be the same.
fn sine(x: f64) -> f64 {
    /// What π has beyond the digits of [`PI`].
    const MORE: f64 = 1.224_646_799_147_353_2e-16;
    type Pair = (f64, f64);
    let pair = |high: f64, low: f64| {
        let sum = high + low;
        (sum, low - (sum - high))
    };
    let times = |a: Pair, b: Pair| {
        let high = a.0 * b.0;
        pair(high, a.0.mul_add(b.0, -high) + (a.0 * b.1 + a.1 * b.0))
    };
    let halves = (x / PI).round();
    let rest = pair((-halves).mul_add(PI, x), -halves * MORE);
    let square = times(rest, rest);
    // The series, from its 15th term to its first.
    let sum = (1..15).rev().fold((1.0, 0.0), |sum, n| {
        let term = times(sum, square);
        let by = f64::from(2 * n * (2 * n + 1));
        let part = term.0 / by;
        let left = ((-part).mul_add(by, term.0) + term.1) / by;
        pair(1.0 - part, (1.0 - (1.0 - part)) - part - left)
    });
    let sine = times(rest, sum).0;
    if halves % 2.0 == 0.0 { sine } else { -sine }
}

/// The rows and columns of the overviews of a raster, the largest first: each has half
/// of those of the one before, rounded down, until both fit in one tile.
pub(super) fn sizes(mut size: [u32; 2]) -> Vec<[u32; 2]> {
    let mut all = Vec::new();
    while size.iter().any(|&n| n > TILE_SIZE) {
        size = size.map(|n| (n / 2).max(1));
        all.push(size);
    }
    all
}

/// The rows or the columns of an overview and of the image that it is made of.
#[derive(Clone, Copy, Debug)]
pub(super) struct Axis {
    method: Resampling,
    from: u32,
    /// How many of the cells of that image lie along one of the overview.
    ratio: f64,
}

/// A cell of an overview along an axis: the cells that it is made of, and what each
/// weighs in it. A mode has no weights.
struct Reach {
    cells: Range<u32>,
    weights: Range<usize>,
}

/// The cells of an overview along an axis.
struct Reaches {
    all: Vec<Reach>,
    weights: Vec<f64>,
}

impl Axis {
    pub(super) fn new(method: Resampling, from: u32, to: u32) -> Self {
        Self {
            method,
            from,
            ratio: f64::from(from) / f64::from(to),
        }
    }

    /// How far the kernel reaches, and the number that a distance in cells is
    /// multiplied with.
    fn scale(&self, radius: f64) -> (f64, f64) {
        let scale = 1.0 / self.ratio;
        let scale = if scale >= 1.0 { 1.0 } else { scale };
        (radius / scale, scale)
    }

    /// The cells that one of the overview is made of.
    fn reach(&self, to: u32) -> Range<u32> {
        let to = f64::from(to);
        let (start, end) = match self.method.kernel() {
            Some((radius, _)) => {
                let (radius, _) = self.scale(radius);
                let centre = (to + 0.5) * self.ratio;
                let start = (centre - radius + 0.5).floor();
                (start as u32, (centre + radius + 0.5) as u32)
            }
            None if self.method == Resampling::Nearest => {
                let at = (0.5 + to * self.ratio) as u32;
                (at, at + 1)
            }
            None => {
                let start = (to * self.ratio + 1e-8) as u32;
                let end = ((to + 1.0) * self.ratio - 1e-8).ceil() as u32;
                (start, end.max(start + 1))
            }
        };
        let end = end.min(self.from);
        start.min(end - 1)..end
    }

    /// The cells that these of the overview are made of.
    pub(super) fn needed(&self, to: &Range<u32>) -> Range<u32> {
        self.reach(to.start).start..self.reach(to.end - 1).end
    }

    /// `is_row` says which of the two ways GDAL has to count a distance.
    fn reaches(&self, to: &Range<u32>, is_row: bool) -> Reaches {
        let mut weights = Vec::new();
        let all = to.clone().map(|to| {
            let cells = self.reach(to);
            let first = weights.len();
            if let Some((radius, kernel)) = self.method.kernel() {
                let (_, scale) = self.scale(radius);
                let centre = (f64::from(to) + 0.5) * self.ratio;
                let mut x = scale * (f64::from(cells.start) - centre + 0.5);
                let mut left = cells.len();
                while left >= 4 {
                    if is_row {
                        let four = [0.0, 1.0, 2.0, 3.0];
                        weights.extend(four.map(|i| kernel(x + i * scale)));
                        x += 4.0 * scale;
                    } else {
                        for _ in 0..4 {
                            weights.push(kernel(x));
                            x += scale;
                        }
                    }
                    left -= 4;
                }
                for _ in 0..left {
                    weights.push(kernel(x));
                    x += scale;
                }
            } else if self.method == Resampling::Average {
                // The cells at both ends count by the part that is covered.
                let start = f64::from(to) * self.ratio;
                let end = (f64::from(to) + 1.0) * self.ratio;
                weights.extend(cells.clone().map(|_| 1.0));
                if cells.len() > 1 {
                    weights[first] = 1.0 - (start - f64::from(cells.start));
                    let last = weights.len() - 1;
                    weights[last] = 1.0 - (f64::from(cells.end) - end);
                }
            }
            Reach {
                cells,
                weights: first..weights.len(),
            }
        });
        Reaches {
            all: all.collect(),
            weights,
        }
    }
}

impl Reaches {
    fn iter(&self) -> impl Iterator<Item = (&Range<u32>, &[f64])> {
        let all = self.all.iter();
        all.map(|r| (&r.cells, &self.weights[r.weights.clone()]))
    }
}

/// A block of the cells of the image that an overview is made of.
pub(super) struct Block<'a> {
    pub(super) rows: Range<u32>,
    pub(super) cols: Range<u32>,
    pub(super) cells: &'a [f32],
}

impl Block<'_> {
    fn row(&self, row: u32, cols: &Range<u32>) -> &[f32] {
        let width = self.cols.len();
        let start = (row - self.rows.start) as usize * width;
        &self.cells[start..][(cols.start - self.cols.start) as usize..][..cols.len()]
    }
}

/// Neither a cell without data nor one that is no number is a value; nor, as for GDAL,
/// one that is within 0.0047 of the number for no data (`ARE_REAL_EQUAL`).
fn is_value(value: f32) -> bool {
    let near = f32::EPSILON * (value + NODATA).abs() * 2.0;
    !value.is_nan() && value != NODATA && (value - NODATA).abs() >= near
}

/// What is written for a result: never the number that stands for no data, but the one
/// that GDAL puts for it, and no data for what is no number.
fn result(value: f32) -> f32 {
    if value.is_nan() {
        NODATA
    } else if value == NODATA {
        const NEXT: f64 = NODATA as f64 + 1e-7 * NODATA as f64;
        NEXT as f32
    } else {
        value
    }
}

/// Whether the longest run of values is shorter than half of the cells.
fn is_sparse(values: impl Iterator<Item = bool>, count: usize) -> bool {
    let (mut run, mut longest) = (0, 0);
    for is_value in values {
        run = if is_value { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest < count / 2
}

/// Fills `to` with these rows and columns of an overview, whose rows are `stride` cells
/// apart there. `from` has all cells that they [need](Axis::needed).
pub(super) fn resample(
    [of_rows, of_cols]: [Axis; 2],
    rows: &Range<u32>,
    cols: &Range<u32>,
    from: &Block<'_>,
    to: &mut [f32],
    stride: usize,
) {
    let lines = to.chunks_mut(stride).map(|line| &mut line[..cols.len()]);
    match of_rows.method {
        Resampling::Nearest => {
            for (row, line) in rows.clone().zip(lines) {
                let from_row = of_rows.reach(row).start;
                for (col, to) in cols.clone().zip(line) {
                    *to = from.row(from_row, &of_cols.reach(col))[0];
                }
            }
        }
        Resampling::Average | Resampling::Mode => {
            let is_mode = of_rows.method == Resampling::Mode;
            let of_rows = of_rows.reaches(rows, true);
            let of_cols = of_cols.reaches(cols, false);
            let mut counts = Vec::new();
            for ((rows, down), line) in of_rows.iter().zip(lines) {
                for ((cols, along), to) in of_cols.iter().zip(line) {
                    let lines = rows.clone().map(|row| from.row(row, cols));
                    *to = if is_mode {
                        mode(lines, &mut counts)
                    } else {
                        average(lines.zip(down), along)
                    };
                }
            }
        }
        _ => convolve([of_rows, of_cols], rows, cols, from, lines),
    }
}

fn average<'a>(lines: impl Iterator<Item = (&'a [f32], &'a f64)>, along: &[f64]) -> f32 {
    let (mut total, mut weight, mut any) = (0.0, 0.0, false);
    for (line, down) in lines {
        let (mut of_line, mut weight_of_line) = (0.0, 0.0);
        for (&value, along) in line.iter().zip(along) {
            if is_value(value) {
                any = true;
                of_line += f64::from(value) * along;
                weight_of_line += along;
            }
        }
        total += of_line * down;
        weight += weight_of_line * down;
    }
    if any {
        result((total / weight) as f32)
    } else {
        NODATA
    }
}

/// Of several values that are as frequent, the one that was so first.
fn mode<'a>(lines: impl Iterator<Item = &'a [f32]>, counts: &mut Vec<(f32, u32)>) -> f32 {
    counts.clear();
    let mut most = 0;
    for &value in lines.flatten().filter(|&&value| is_value(value)) {
        let at = counts.iter().position(|(one, _)| *one == value);
        let at = at.unwrap_or_else(|| {
            counts.push((value, 0));
            counts.len() - 1
        });
        counts[at].1 += 1;
        if counts[at].1 > counts[most].1 {
            most = at;
        }
    }
    counts.get(most).map_or(NODATA, |(value, _)| *value)
}

/// The columns first, then the rows, each with the weights of the cells that have a
/// value.
fn convolve<'a>(
    [of_rows, of_cols]: [Axis; 2],
    rows: &Range<u32>,
    cols: &Range<u32>,
    from: &Block<'_>,
    lines: impl Iterator<Item = &'a mut [f32]>,
) {
    /// What GDAL's mask has for a value, which its sums of a row are multiplied with.
    const MASK: f64 = 255.0;
    let checks = of_rows.method.has_negative_weights();
    let (of_rows, of_cols) = (of_rows.reaches(rows, true), of_cols.reaches(cols, false));
    let width = cols.len();
    // The means along the rows, and whether there is one.
    let mut along = Vec::with_capacity(from.rows.len() * width);
    for row in from.rows.clone() {
        along.extend(of_cols.iter().map(|(cols, weights)| {
            let line = from.row(row, cols);
            if checks && is_sparse(line.iter().map(|&v| is_value(v)), line.len()) {
                return None;
            }
            let (mut sum, mut weight) = (0.0, 0.0);
            let weigh = |(&value, w): (&f32, &f64)| {
                if is_value(value) {
                    let w = w * MASK;
                    (f64::from(value) * w, w)
                } else {
                    (0.0, 0.0)
                }
            };
            let (fours, rest) = weights.as_chunks::<4>();
            let (values, last) = line.as_chunks::<4>();
            for (values, weights) in values.iter().zip(fours) {
                let mut of_four = 0.0;
                for pair in values.iter().zip(weights) {
                    let (value, w) = weigh(pair);
                    sum += value;
                    of_four += w;
                }
                weight += of_four;
            }
            for pair in last.iter().zip(rest) {
                let (value, w) = weigh(pair);
                sum += value;
                weight += w;
            }
            (weight > 0.0).then(|| sum / weight)
        }));
    }
    for ((rows, down), line) in of_rows.iter().zip(lines) {
        let start = (rows.start - from.rows.start) as usize * width;
        for (col, to) in line.iter_mut().enumerate() {
            let means = || along[start + col..].iter().step_by(width).take(rows.len());
            *to = if checks && is_sparse(means().map(Option::is_some), rows.len()) {
                NODATA
            } else {
                let (mut sum, mut weight) = (0.0, 0.0);
                for (mean, w) in means().zip(down) {
                    if let Some(mean) = mean {
                        sum += mean * w;
                        weight += w;
                    }
                }
                if weight > 0.0 {
                    result(((sum / weight) as f32).clamp(f32::MIN, f32::MAX))
                } else {
                    NODATA
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A whole overview of an image.
    fn whole(method: Resampling, [nrows, ncols]: [u32; 2], cells: &[f32]) -> Vec<f32> {
        let to = [nrows, ncols].map(|n| (n / 2).max(1));
        let axes = [
            Axis::new(method, nrows, to[0]),
            Axis::new(method, ncols, to[1]),
        ];
        let from = Block {
            rows: 0..nrows,
            cols: 0..ncols,
            cells,
        };
        let mut all = vec![0.0; (to[0] * to[1]) as usize];
        resample(
            axes,
            &(0..to[0]),
            &(0..to[1]),
            &from,
            &mut all,
            to[1] as usize,
        );
        all
    }

    /// Sines to 20 digits, of the angles that these `f64` are, and those of the system,
    /// which are off by one bit at most.
    #[test]
    fn a_sine_is_the_same_everywhere() {
        assert_eq!(sine(0.5), 0.479_425_538_604_203);
        assert_eq!(sine(3.0), 0.141_120_008_059_867_2);
        assert_eq!(sine(PI), 1.224_646_799_147_353_2e-16);
        assert_eq!(sine(-3.0 * PI), -3.673_940_397_442_059_4e-16);
        let mut same = 0;
        for i in 0..20_000 {
            let x = f64::from(i - 10_000) * 0.000_942_5;
            let (ours, theirs) = (sine(x), x.sin());
            let bits = ours.to_bits().abs_diff(theirs.to_bits());
            assert!(bits <= 1, "{x}: {ours} for {theirs}");
            same += u32::from(bits == 0);
        }
        assert!(same > 15_000, "{same}");
        if cfg!(all(target_os = "linux", target_env = "gnu")) {
            assert!(same > 19_900, "{same}");
        }
    }

    #[test]
    fn the_sizes_are_halved_until_one_tile_holds_them() {
        assert_eq!(sizes([512, 512]), [[0; 2]; 0]);
        assert_eq!(sizes([513, 1]), [[256, 1]]);
        assert_eq!(sizes([1025, 3000]), [[512, 1500], [256, 750], [128, 375]]);
    }

    #[test]
    fn a_flat_raster_stays_flat_and_an_empty_one_empty() {
        for method in Resampling::ALL {
            for size in [[1, 7], [6, 6], [9, 5]] {
                let count = (size[0] * size[1]) as usize;
                for value in [12.0, NODATA] {
                    let made = whole(method, size, &vec![value; count]);
                    assert!(made.iter().all(|&v| v == value), "{method:?} {size:?}");
                }
            }
        }
    }

    #[test]
    fn cells_without_data_do_not_count() {
        let n = NODATA;
        #[rustfmt::skip]
        let cells = [
            1.0, 2.0, n, 4.0,
            3.0, n,   n, 4.0,
            n,   n,   7.0, 8.0,
            n,   n,   7.0, f32::NAN,
        ];
        assert_eq!(
            whole(Resampling::Average, [4, 4], &cells),
            [2.0, 4.0, n, 22.0 / 3.0]
        );
        assert_eq!(whole(Resampling::Mode, [4, 4], &cells), [1.0, 4.0, n, 7.0]);
        assert_eq!(whole(Resampling::Nearest, [4, 4], &cells), [1.0, n, n, 7.0]);
    }

    /// Of an odd number of cells the overview has a part of three in each of its own.
    #[test]
    fn a_mean_counts_cells_by_the_part_that_is_covered() {
        let made = whole(Resampling::Average, [1, 5], &[1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(made, [(1.0 + 2.0 + 1.5) / 2.5, (1.5 + 4.0 + 5.0) / 2.5]);
    }

    #[test]
    fn a_result_is_never_the_number_of_no_data() {
        let made = whole(Resampling::Average, [1, 2], &[-9998.0, -10000.0]);
        assert!(made[0] < NODATA && made[0] > -9999.01, "{made:?}");
    }

    /// As in GDAL, a result beyond the largest `f32` is that. What infinities make that is
    /// no number is no data, where GDAL has NaN.
    #[test]
    fn a_result_stays_in_the_range_of_its_type() {
        let (most, inf) = (f32::MAX, f32::INFINITY);
        let step = [most, most, most, most, 0.0, 0.0, 0.0, 0.0];
        let mut beyond = 0;
        for method in [Resampling::Cubic, Resampling::Lanczos] {
            for sign in [1.0, -1.0] {
                let cells = step.map(|v| v * sign);
                let made = whole(method, [1, 8], &cells);
                assert!(made.iter().all(|v| v.is_finite()), "{method:?}: {made:?}");
                beyond += made.iter().filter(|v| **v == most * sign).count();
            }
        }
        assert!(beyond >= 4, "{beyond}");
        let made = whole(Resampling::Average, [1, 4], &[inf, -inf, inf, 1.0]);
        assert_eq!(made, [NODATA, inf]);
    }

    #[test]
    fn a_method_has_a_name() {
        for method in Resampling::ALL {
            let name = method.name();
            assert_eq!(Resampling::from_name(name), Some(method));
            assert_eq!(Resampling::from_name(&name.to_uppercase()), Some(method));
        }
        assert_eq!(Resampling::from_name("gauss"), None);
        assert_eq!(Resampling::default(), Resampling::Bilinear);
    }

    /// Cut anywhere, an overview has the same cells.
    #[test]
    fn a_part_is_that_of_the_whole() {
        let size = [23, 37];
        let mut seed = 7u32;
        let cells: Vec<f32> = (0..23 * 37)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                match seed >> 16 & 15 {
                    0..5 => NODATA,
                    n => n as f32 / 3.0,
                }
            })
            .collect();
        for method in Resampling::ALL {
            let all = whole(method, size, &cells);
            let axes = [Axis::new(method, 23, 11), Axis::new(method, 37, 18)];
            let (rows, cols) = (4..9, 6..13);
            let [from_rows, from_cols] = [axes[0].needed(&rows), axes[1].needed(&cols)];
            let part = from_rows.clone().flat_map(|row| {
                let start = row as usize * 37;
                &cells[start + from_cols.start as usize..start + from_cols.end as usize]
            });
            let part: Vec<f32> = part.copied().collect();
            let from = Block {
                rows: from_rows,
                cols: from_cols,
                cells: &part,
            };
            let mut made = vec![0.0; 5 * 10];
            resample(axes, &rows, &cols, &from, &mut made, 10);
            for (row, line) in rows.zip(made.chunks(10)) {
                let start = row as usize * 18;
                assert_eq!(line[..7], all[start + 6..start + 13], "{method:?}");
                assert_eq!(line[7..], [0.0; 3]);
            }
        }
    }
}
