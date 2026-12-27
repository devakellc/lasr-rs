//! The cells of `rasterize` with `connect` (ST-12): the value of a triangulation at the
//! centre of each.

use std::f64::consts::FRAC_1_SQRT_2;
use std::ops::Add;

use lasrust_algo::Motion;
use lasrust_core::{Cell, Grid, NODATA};
use rayon::prelude::*;

use super::Triangulation;
use super::words::wider;
use crate::plan::{self, Boxes, Core, LargerBuffer};
use crate::raster::{Block, ChunkCells, Complete, MergedCells};
use crate::runner::Error;

/// So many cells are looked up one after the other: a millisecond or less.
const WORK: usize = 1 << 12;

/// The values of some cells, and which are sure (ST-11).
pub(super) struct Interpolated {
    /// Row by row; [`NODATA`] where there is none.
    pub(super) values: Vec<f32>,
    /// Whether the points that the chunk did not read could not change them. A cell
    /// that is not written is.
    sure: Vec<bool>,
}

impl Interpolated {
    /// Those of a block of cells of a grid, of which the chunk writes some, and gives
    /// others what is sure.
    pub(super) fn new(
        made: &Triangulation,
        grid: &Grid,
        block: &Block,
        share: impl Fn(Cell) -> Share + Sync,
        check: impl Fn() -> Result<(), Error> + Sync,
    ) -> Result<Self, Error> {
        let count = usize::try_from(block.len());
        let count = count.map_err(|_| Error::Misused("a block of cells beyond the memory"))?;
        let (mut values, mut sure) = (vec![NODATA; count], vec![true; count]);
        let parts = values.par_chunks_mut(WORK).zip(sure.par_chunks_mut(WORK));
        parts.enumerate().try_for_each(|(part, (values, sure))| {
            check()?;
            let mut lookup = made.lookup();
            for (at, (value, sure)) in (part * WORK..).zip(values.iter_mut().zip(sure)) {
                let across = block.cols.len();
                // Within the block, whose numbers are `u32`.
                let cell = Cell {
                    row: block.rows.start + (at / across) as u32,
                    col: block.cols.start + (at % across) as u32,
                };
                let share = share(cell);
                if share == Share::Nothing {
                    continue;
                }
                let [x, y] = grid.centre(cell);
                let found = lookup.find(x, y);
                if share == Share::Writes {
                    *sure = found.is_sure;
                } else if !found.is_sure {
                    continue;
                }
                if let Some(found) = found.value.map(|v| v as f32).filter(|v| v.is_finite()) {
                    *value = found;
                }
            }
            Ok::<(), Error>(())
        })?;
        Ok(Self { values, sure })
    }

    /// How many are not sure.
    pub(super) fn unsure(&self) -> Unsure {
        let cells = self.values.par_iter().zip(&self.sure);
        let unsure = cells.filter(|(_, sure)| !**sure);
        unsure
            .map(|(value, _)| Unsure::of(*value))
            .reduce(Unsure::default, |a, b| a + b)
    }

    /// The values, and which of the cells of this block, theirs, are complete.
    pub(super) fn into_window(self, block: &Block) -> (Vec<f32>, Complete) {
        (self.values, Complete::each(block.clone(), self.sure))
    }
}

/// How many cells are not sure.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Unsure {
    /// Those with a value, which another could take the place of.
    pub(super) valued: u64,
    /// Those without, which could have one.
    pub(super) empty: u64,
}

impl Add for Unsure {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            valued: self.valued + other.valued,
            empty: self.empty + other.empty,
        }
    }
}

impl Unsure {
    /// One cell that holds this.
    pub(super) fn of(value: f32) -> Self {
        let is_empty = value == NODATA;
        Self {
            valued: u64::from(!is_empty),
            empty: u64::from(is_empty),
        }
    }

    /// What the run says of them, once, by the stage that wrote them, with the buffer
    /// that it had and the one, when there is such a one, with which every cell without a
    /// value is sure to have none (D359).
    pub(super) fn warning(
        self,
        stage: &str,
        larger: LargerBuffer,
        enough: Option<f64>,
    ) -> Option<String> {
        let Self { valued, empty } = self;
        let what = match (valued, empty) {
            (0, 0) => return None,
            (0, _) => format!("{empty} without a value"),
            (_, 0) => format!("{valued} with a value"),
            _ => format!("{valued} with a value, {empty} without one"),
        };
        let enough = enough.filter(|&enough| enough > larger.than && empty > 0);
        let settles = enough.map(|enough| {
            let without = larger.without();
            format!(
                "{without}a `buffer` of {enough}, for the `max_edge`, settles those without a value"
            )
        });
        let helps = match settles {
            Some(settles) if valued == 0 => settles,
            Some(settles) => format!("{settles}; {}", wider(larger, "the points")),
            None => wider(larger, "the points"),
        };
        Some(format!(
            "{stage}: points that their chunks did not read could change cells of the raster: \
             {what}; {helps}"
        ))
    }
}

/// The chunks of a run that write one raster, by their core regions.
pub(super) struct Neighbours {
    cores: Boxes,
    of_pieces: bool,
}

impl Neighbours {
    /// Those of the places that `writes` says: a chunk that is stopped leaves its cells to
    /// the others (D424). `None` when there is no other chunk.
    pub(super) fn new(chunks: &plan::Chunks, writes: impl Fn(usize) -> bool) -> Option<Self> {
        let core = |chunk: plan::Chunk| match chunk.core().bounds() {
            Some(b) if writes(chunk.place()) => [b.xmin(), b.ymin(), b.xmax(), b.ymax()],
            // It touches nothing.
            _ => [
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ],
        };
        (chunks.len() > 1).then(|| Self {
            cores: Boxes::new(chunks.iter().map(core)),
            of_pieces: false,
        })
    }

    /// Those whose chunks have the points of each other in their buffers and share out what
    /// is there, as trees (D408) and points on the edges of files: a query and a file run
    /// alone have all of their own, whatever others have, so that only the pieces that
    /// one was cut into (EN-12) are among each other.
    pub(super) fn of_trees(
        chunks: &plan::Chunks,
        independent_files: bool,
        writes: impl Fn(usize) -> bool,
    ) -> Option<Self> {
        let of_pieces = independent_files || chunks.get(0)?.query().is_some();
        Some(Self {
            of_pieces,
            ..Self::new(chunks, writes)?
        })
    }

    /// The others whose core regions are no farther than this from that of a chunk.
    pub(super) fn around(
        &self,
        chunk: &plan::Chunk,
        chunks: &plan::Chunks,
        by: f64,
    ) -> Result<Vec<plan::Chunk>, Error> {
        let Some(b) = chunk.core().bounds() else {
            return Ok(Vec::new());
        };
        let area = [b.xmin() - by, b.ymin() - by, b.xmax() + by, b.ymax() + by];
        let places = self.cores.all(area).into_iter().map(|place| place as usize);
        let others = places.filter(|place| *place != chunk.place());
        let of_plan = |place| {
            let chunk = chunks.get(place);
            chunk.ok_or(Error::Misused("a chunk that the plan does not have"))
        };
        let others = others.map(of_plan);
        let counts = |other: &Result<plan::Chunk, Error>| {
            !self.of_pieces || other.as_ref().map_or(true, |o| o.index() == chunk.index())
        };
        others.filter(counts).collect()
    }

    /// The others that may have cells of a chunk, of which each may write so many beside
    /// its region.
    pub(super) fn of(
        &self,
        chunk: &plan::Chunk,
        chunks: &plan::Chunks,
        merged: &MergedCells,
        beside: Option<u32>,
    ) -> Result<Vec<Writer>, Error> {
        // An aligned region is no more than two cells larger on each side, and with a
        // window a chunk writes the cells that it reaches too.
        let cells = 4.0 + 2.0 * f64::from(beside.unwrap_or_default());
        let by = cells * merged.grid().resolution() + 2.0 * merged.half();
        let others = self.around(chunk, chunks, by)?;
        let writer = |chunk: plan::Chunk| {
            let cells = merged.of(&chunk);
            let cells = cells.map_err(|error| Error::Stage(Box::new(error)))?;
            Ok(Writer::new(cells, &chunk, beside.is_some()))
        };
        others.into_iter().map(writer).collect()
    }
}

/// A chunk and the cells that it can write.
pub(super) struct Writer {
    cells: ChunkCells,
    core: Core,
    /// Whether it writes cells beside its region too, as a filter of cells does.
    beside: bool,
}

impl Writer {
    pub(super) fn new(cells: ChunkCells, chunk: &plan::Chunk, beside: bool) -> Self {
        let core = chunk.core();
        Self {
            cells,
            core,
            beside,
        }
    }

    pub(super) fn cells(&self) -> &ChunkCells {
        &self.cells
    }

    /// Whether it can write a cell: those of its aligned core region that the mask of a
    /// circle leaves (DM-30, DM-31). The cells beside it that points on its edges bring
    /// are for points alone. A filter of cells writes all that it has.
    fn can(&self, cell: Cell) -> bool {
        (self.beside || self.cells.is_aligned(cell)) && self.cells.rank(cell).is_some()
    }

    /// How far a place is from the core region.
    pub(super) fn away(&self, [x, y]: [f64; 2]) -> f64 {
        match self.core {
            Core::Rectangle(b) => {
                let away = |v: f64, low: f64, high: f64| (low - v).max(v - high).max(0.0);
                away(x, b.xmin(), b.xmax()).hypot(away(y, b.ymin(), b.ymax()))
            }
            Core::Disc {
                x: centre_x,
                y: centre_y,
                radius,
            } => ((x - centre_x).hypot(y - centre_y) - radius).max(0.0),
            Core::Empty => f64::INFINITY,
        }
    }

    /// Which of several has a cell, the lowest: one whose core region holds the centre,
    /// and of these the first. A cell beside all regions is that of the nearest filter,
    /// which knows most around it.
    fn is_before(&self, other: &Self, centre: [f64; 2]) -> bool {
        let rank = |of: &Self| match of.away(centre) {
            away if of.beside => away,
            away => f64::from(u8::from(away > 0.0)),
        };
        let by_rank = rank(self).total_cmp(&rank(other));
        by_rank
            .then(self.cells.place().cmp(&other.cells.place()))
            .is_lt()
    }
}

/// What a chunk has to do with a cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Share {
    /// It writes and counts it.
    Writes,
    /// Another chunk does, which may have no value where this one is sure of one: a value
    /// wins over no data (DM-32). One that is not sure stays away, since the other may be
    /// sure that there is none.
    IfSure,
    /// Not one of its cells.
    Nothing,
}

/// The cells that a chunk writes. Regions grown to whole cells overlap, and no point says
/// which chunk a cell belongs to, so that each has one that writes it: that whose core
/// region holds its centre knows most around it.
///
/// Behind a matrix a raster has one chunk (D251), and the box around its region holds
/// places far from it: of these the cells count that the region touches.
pub(super) struct Writes<'a> {
    of: &'a Writer,
    others: &'a [Writer],
    /// The way back, and from the centre of a cell to its corners.
    back: Option<(Motion, f64)>,
}

impl<'a> Writes<'a> {
    pub(super) fn new(of: &'a Writer, others: &'a [Writer], moved: Option<&Motion>) -> Self {
        let half = of.cells.grid().resolution() * FRAC_1_SQRT_2;
        // As far as that is where the region lies.
        let back = moved.and_then(|moved| Some((moved.inverse()?, half * moved.longest_back()?)));
        Self { of, others, back }
    }

    /// Behind a matrix, whether the region touches a cell; else every one counts.
    pub(super) fn touches(&self, cell: Cell) -> bool {
        let Some((back, half)) = &self.back else {
            return true;
        };
        let [x, y] = self.of.cells.grid().centre(cell);
        let at = back.point([x, y, 0.0]);
        at.is_some_and(|[x, y, _]| self.of.away([x, y]) <= *half)
    }

    pub(super) fn share(&self, cell: Cell) -> Share {
        if !self.of.can(cell) {
            return Share::Nothing;
        }
        if self.back.is_some() {
            return match self.touches(cell) {
                true => Share::Writes,
                false => Share::Nothing,
            };
        }
        let centre = self.of.cells.grid().centre(cell);
        let is_before = |other: &Writer| other.is_before(self.of, centre) && other.can(cell);
        match self.others.iter().any(is_before) {
            true => Share::IfSure,
            false => Share::Writes,
        }
    }

    pub(super) fn has(&self, cell: Cell) -> bool {
        self.share(cell) == Share::Writes
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use lasrust_core::BoundingBox;

    use super::*;
    use crate::pipeline::Query;
    use crate::plan::random::Random;
    use crate::plan::{Buffer, Chunks, Cutting, Source};

    /// However a run is cut, by files with gaps, by a grid or by queries: each cell that a
    /// chunk can write is written by one, and where the core region of one holds its
    /// centre, by such a one.
    #[test]
    fn each_cell_has_one_writer() {
        let mut r = Random::new(8);
        let bounds = |b: [f64; 4]| BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap();
        let mut seen = [0; 4];
        for round in 0..if cfg!(miri) { 8 } else { 400 } {
            let area = |r: &mut Random| {
                let [x, y, w, h] = [40.0, 40.0, 25.0, 25.0].map(|most| most * r.unit());
                [x, y, x + w, y + h]
            };
            let sources = (0..1 + r.below(4)).map(|_| Source {
                stem: "s".into(),
                bounds: bounds(area(&mut r)),
            });
            let sources = sources.collect();
            let queries: Vec<Query> = match round % 4 {
                0 => (0..3)
                    .map(|_| Query::Circle {
                        x: 60.0 * r.unit(),
                        y: 60.0 * r.unit(),
                        radius: 15.0 * r.unit(),
                    })
                    .collect(),
                1 => (0..3)
                    .map(|_| Query::Rectangle(bounds(area(&mut r))))
                    .collect(),
                _ => Vec::new(),
            };
            let cutting = Cutting {
                chunk: if round % 4 == 2 { 7.3 } else { 0.0 },
                queries: &queries,
                noprocess: None,
                buffer: Buffer::new(2.0, []).unwrap(),
            };
            let Ok(chunks) = Chunks::new(sources, &cutting) else {
                continue;
            };
            let res = [1.0, 2.5][round / 4 % 2];
            let merged = MergedCells::new(&chunks, res, res, round % 8 == 7).unwrap();
            let neighbours = Neighbours::new(&chunks, |_| true);
            let mut can = BTreeMap::new();
            let mut writes = Vec::new();
            for chunk in chunks.iter() {
                let of = Writer::new(merged.of(&chunk).unwrap(), &chunk, false);
                let others = neighbours.as_ref();
                let others = others.map(|all| all.of(&chunk, &chunks, &merged, None).unwrap());
                let others = others.unwrap_or_default();
                let has = Writes::new(&of, &others, None);
                for cell in of.cells().block().cells() {
                    let is_inside = of.away(merged.grid().centre(cell)) == 0.0;
                    if of.can(cell) {
                        *can.entry((cell.row, cell.col)).or_insert(false) |= is_inside;
                    }
                    let is_blank = of.cells().is_blank(cell);
                    seen[3] += usize::from(is_blank);
                    if has.has(cell) {
                        assert!(!is_blank, "{round}: beside the circle");
                        writes.push(((cell.row, cell.col), is_inside));
                    }
                }
            }
            writes.sort_unstable();
            seen[0] += usize::from(chunks.len() > 1);
            seen[1] += writes.iter().filter(|(_, is_inside)| !is_inside).count();
            seen[2] += writes.len();
            assert!(writes.into_iter().eq(can), "{round}");
        }
        let least = if cfg!(miri) { 0 } else { 200 };
        assert!(seen.iter().all(|&n| n > least), "{seen:?}");
    }

    /// A cell between two files is written by none (D354), also where it is the one that
    /// a point counts in on the edge of the first, which is less than 10⁻⁶ of a cell from
    /// it. The regions reach a cell further where an edge lies on a line between cells.
    #[test]
    fn a_cell_in_a_gap_has_no_writer() {
        let source = |xmin, xmax| Source {
            stem: "s".into(),
            bounds: BoundingBox::new(xmin, 0.3, xmax, 3.7).unwrap(),
        };
        let cutting = Cutting {
            chunk: 0.0,
            queries: &[],
            noprocess: None,
            buffer: Buffer::new(2.0, []).unwrap(),
        };
        let chunks =
            Chunks::new(vec![source(0.3, 10.0 - 1e-7), source(12.3, 19.7)], &cutting).unwrap();
        let merged = MergedCells::new(&chunks, 1.0, 1.0, false).unwrap();
        let grid = merged.grid();
        let writer = |chunk| Writer::new(merged.of(&chunk).unwrap(), &chunk, false);
        let writers: Vec<Writer> = chunks.iter().map(writer).collect();
        let (mut beside, mut written) = (0, BTreeMap::new());
        for (of, other) in [(0, 1), (1, 0)] {
            let writes = Writes::new(&writers[of], &writers[other..=other], None);
            for cell in writers[of].cells().block().cells() {
                let west = grid.centre(cell)[0].floor() as i32;
                beside += usize::from((10..12).contains(&west));
                if writes.has(cell) {
                    *written.entry(west).or_insert(0) += 1;
                }
            }
        }
        // The block of the first has the cell of a point on its edge.
        assert!(beside > 0);
        let expected = (0..20).filter(|west| !(10..12).contains(west));
        let expected: BTreeMap<i32, i32> = expected.map(|west| (west, 4)).collect();
        assert_eq!(written, expected);
    }

    #[test]
    fn the_warning_says_what_can_change_first() {
        let of = |valued, empty, enough| {
            let larger = LargerBuffer {
                than: 20.0,
                is_alone: false,
            };
            Unsure { valued, empty }.warning("stage 4, 'focal'", larger, enough)
        };
        assert_eq!(of(0, 0, None), None);
        let change = "stage 4, 'focal': points that their chunks did not read could change cells \
                      of the raster: ";
        let wider = "; each chunk read the points up to 20 around it, and a `buffer` wider than \
                     the gaps in the points helps, but not everywhere at the outer edge of all \
                     points";
        let edge = "; a `buffer` of 20.5, for the `max_edge`, settles those without a value";
        for (valued, empty, enough, cells, helps) in [
            (
                5,
                7,
                None,
                "5 with a value, 7 without one",
                wider.to_owned(),
            ),
            (0, 7, Some(10.0), "7 without a value", wider.to_owned()),
            (5, 0, Some(20.5), "5 with a value", wider.to_owned()),
            (0, 7, Some(20.5), "7 without a value", edge.to_owned()),
            (
                5,
                7,
                Some(20.5),
                "5 with a value, 7 without one",
                format!("{edge}{wider}"),
            ),
        ] {
            let warning = of(valued, empty, enough).unwrap();
            assert_eq!(warning, format!("{change}{cells}{helps}"));
        }
    }

    /// Against all blocks, on small patterns.
    #[test]
    fn the_complete_cells_are_the_largest_sure_block() {
        let mut state = 5_u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            state >> 40
        };
        for round in 0..if cfg!(miri) { 20 } else { 2000 } {
            let of = Block {
                rows: 7..7 + (next() % 7) as u32,
                cols: 3..3 + (next() % 7) as u32,
            };
            let count = of.len() as usize;
            let sure: Vec<bool> = (0..count).map(|_| next() % 10 < round % 11).collect();
            let is_sure = |row: u32, col: u32| {
                let row = (row - of.rows.start) as usize;
                sure[row * of.cols.len() + (col - of.cols.start) as usize]
            };
            let mut most = 0;
            for top in of.rows.clone() {
                for end in top..=of.rows.end {
                    for left in of.cols.clone() {
                        for right in left..=of.cols.end {
                            let all = (top..end).all(|r| (left..right).all(|c| is_sure(r, c)));
                            if all {
                                most = most.max((end - top) * (right - left));
                            }
                        }
                    }
                }
            }
            let values = (0..count).map(|_| [NODATA, 1.0][(next() % 2) as usize]);
            let made = Interpolated {
                values: values.collect(),
                sure: sure.clone(),
            };
            let unsure = |has_value: bool| {
                let cells = made.values.iter().zip(&sure);
                let of = cells.filter(|&(&v, &s)| !s && (v != NODATA) == has_value);
                of.count() as u64
            };
            let (valued, empty) = (unsure(true), unsure(false));
            assert_eq!(made.unsure(), Unsure { valued, empty });
            let (_, complete) = made.into_window(&of);
            let found = complete.block();
            assert_eq!(found.len(), u64::from(most), "{found:?}");
            assert!(found.cells().all(|cell| is_sure(cell.row, cell.col)));
            // The others are known too, one by one.
            let mut cells = of.cells();
            assert!(cells.all(|c| complete.contains(c) == is_sure(c.row, c.col)));
        }
    }
}
