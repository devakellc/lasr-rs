//! The spatial index of a `.lax` file (IO-48): which intervals of the point
//! records of a LAS or LAZ file hold the points of a region.
//!
//! Ported from LASzip as lasR vendors it at the reference commit `c16f7aa9`,
//! tag `v0.23` (Apache-2.0, (c) 2007-2022 rapidlasso GmbH): the reading of
//! the file and the merging of intervals from `lasindex.cpp`,
//! `lasquadtree.cpp` and `lasinterval.cpp` of `src/vendor/LASzip`, and
//! `FileExtSet` of `mydefs.cpp`; the writing of an index is in `writer`. See `THIRD_PARTY.md`.
//!
//! The file holds a quadtree over the box of the points and, for each cell
//! that holds points, the intervals of the records that lie in it. An
//! interval may also hold records of other cells: LASlib joins those of a
//! cell that are close, and joins again those of the cells of a query when
//! fewer than [`THRESHOLD`] records lie between them. What an index gives is
//! therefore a superset: whoever reads the records tests their position.
//!
//! # Where the port leaves its source
//!
//! For a region that lasR asks for and an index that lasR or LAStools wrote,
//! the intervals are those of LASlib (`tests/golden/lax`). They differ where
//! LASlib would lose points (V85 to V87 of the specification):
//!
//! - a region is closed: a cell whose west or south edge is the east or
//!   north edge of the region is selected (LASlib leaves it out, and lasR
//!   grows its regions by 1e-9 to get it);
//! - a cell on the outer edge of the tree is taken to extend beyond it,
//!   since LASlib puts there the points that lie beyond, those outside a
//!   stale header box (V28) or outside a tree whose `f32` edges were rounded
//!   inwards, and then does not find them;
//! - records are ordered by 64-bit numbers, where LASlib orders by their
//!   lower 32 bits and drops intervals beyond record 2^32;
//! - for points read into another scale, the cells that rounding can carry
//!   a point from are selected ([`LasFile::candidates`], V87);
//! - an index that is malformed, or that does not fit its file
//!   ([`LaxIndex::check`], [`LasFile::read_candidates`]), is not used.
//!
//! Every record LASlib selects is selected here, but for a box without width
//! or height that lies on a cell line: LASlib gives the cell before the line,
//! this module the one after it, where the points on the line are.

mod embedded;
mod quadtree;
mod writer;

use std::fmt;
use std::io::ErrorKind;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use lasrust_core::cloud::PointCloud;
use lasrust_core::schema::Schema;

pub use self::embedded::LaxPlace;
use self::quadtree::{Bounds, MAX_LEVELS, Place, Quadtree};
pub use self::writer::{LaxBuilder, LaxCells, LaxPart};
use super::coordinates::{Conversion, ROUNDINGS};
use super::file::{LasFile, Selected};
use super::laz::Unit;
use super::region::Region;
use crate::error::Error;
use crate::location::Location;
use crate::source::{ByteSource, LocalFile};
use crate::warning::{Warning, WarningKind};

/// Two intervals of a query are read as one when the first record of the
/// second is at most this far from the last record of the first: 999 records
/// between them (`LASinterval`, whose default no reader changes).
pub const THRESHOLD: u64 = 1000;

/// The most records of an uncompressed file in one of the reads of
/// [`LasFile::candidate_reads`]: the largest batch IO-29 aims at.
pub const MAX_READ: u64 = 1_000_000;

/// Why a `.lax` file cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaxFault(String);

impl fmt::Display for LaxFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LaxFault {}

fn fault<T>(reason: impl Into<String>) -> Result<T, LaxFault> {
    Err(LaxFault(reason.into()))
}

/// An interval of records, both ends included, as the file holds it.
type Interval = (u64, u64);

/// A cell that holds points.
#[derive(Clone, Debug)]
struct Cell {
    /// The number of points of the file that lie in it.
    points: u64,
    /// Its intervals, in [`LaxIndex::intervals`].
    intervals: Range<usize>,
}

/// The index of a `.lax` file. What it holds is bounded by the bytes it was
/// parsed from, never by a number they give.
#[derive(Clone, Debug)]
pub struct LaxIndex {
    tree: Quadtree,
    /// The cells of the index, sorted and distinct; `cells` in this order.
    places: Vec<Place>,
    cells: Vec<Cell>,
    intervals: Vec<Interval>,
    /// Whether it was inside its file, for the errors.
    is_inside: bool,
}

/// What an index gives for a region: the intervals of records to read, and
/// what these records must show for the index to be that of the file.
#[derive(Clone, Debug, Default)]
pub struct Candidates {
    intervals: Vec<Range<u64>>,
    /// Records that the index puts in a cell, the ends of its intervals,
    /// sorted, with the position of the cell in `bounds`.
    members: Vec<(u64, usize)>,
    bounds: Vec<Bounds>,
    /// How far X and Y may have moved when the points are read, for the
    /// cells to be all those the region can take points from; `None` when
    /// they must not have changed at all.
    moved: [Option<f64>; 2],
    /// That of the index.
    is_inside: bool,
}

/// What to read at once of the records an index gave: those of one read unit
/// of a file (IO-29), so that each unit is fetched and decoded once
/// ([`LasFile::candidate_reads`]).
#[derive(Clone, Debug)]
pub struct CandidateRead {
    /// The schema of the file it is for, to tell that file.
    file: Arc<Schema>,
    unit: Unit,
    records: Vec<Range<u64>>,
}

impl PartialEq for CandidateRead {
    /// The same records of the same unit of the same open file.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.file, &other.file)
            && self.unit == other.unit
            && self.records == other.records
    }
}

impl Eq for CandidateRead {}

impl CandidateRead {
    /// The unit that holds the records: a chunk of a LAZ file, the whole
    /// file when it is read as one sequential unit, or the records themselves
    /// of an uncompressed one.
    pub fn unit(&self) -> &Unit {
        &self.unit
    }

    /// The records, sorted and disjoint: those of the points that reading it
    /// gives, one after the other.
    pub fn records(&self) -> &[Range<u64>] {
        &self.records
    }

    /// The number of records.
    pub fn len(&self) -> u64 {
        self.records.iter().map(|r| r.end - r.start).sum()
    }

    /// Whether it holds no record, which none that is given does.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Candidates {
    /// The records that hold every point of the region, and others: disjoint
    /// intervals in file order.
    pub fn intervals(&self) -> &[Range<u64>] {
        &self.intervals
    }

    /// The number of records of the intervals.
    pub fn records(&self) -> u64 {
        self.intervals.iter().map(|r| r.end - r.start).sum()
    }

    /// The first record that does not lie where the index says, with its
    /// position, among the points of `cloud`, those of the records `ranges`
    /// one after the other: the first and the last record of each interval of
    /// a cell are points of the cell, within `tolerance` along X and Y.
    fn misplaced(
        &self,
        ranges: &[Range<u64>],
        cloud: &PointCloud,
        tolerance: [f64; 2],
    ) -> Option<(u64, f64, f64)> {
        let [sx, sy, _] = cloud.schema().coordinates();
        let [tx, ty] = tolerance;
        // The points of the ranges before this one.
        let mut before = 0;
        ranges.iter().find_map(|range| {
            let base = before;
            before += range.end - range.start;
            let from = self.members.partition_point(|m| m.0 < range.start);
            self.members[from..]
                .iter()
                .take_while(|m| m.0 < range.end)
                .find_map(|&(record, cell)| {
                    let i = usize::try_from(base + record - range.start).ok()?;
                    let x = sx.coordinate(*cloud.x().get(i)?);
                    let y = sy.coordinate(*cloud.y().get(i)?);
                    let [xmin, ymin, xmax, ymax] = self.bounds[cell];
                    let inside =
                        xmin - tx <= x && x <= xmax + tx && ymin - ty <= y && y <= ymax + ty;
                    (!inside).then_some((record, x, y))
                })
        })
    }
}

/// Reads little-endian numbers from the front of a slice.
struct Bytes<'a> {
    rest: &'a [u8],
    length: usize,
}

impl Bytes<'_> {
    fn take<const N: usize>(&mut self, what: &str) -> Result<[u8; N], LaxFault> {
        match self.rest.split_first_chunk() {
            Some((bytes, rest)) => {
                self.rest = rest;
                Ok(*bytes)
            }
            None => fault(format!("it ends at byte {} within {what}", self.length)),
        }
    }

    fn u32(&mut self, what: &str) -> Result<u32, LaxFault> {
        self.take(what).map(u32::from_le_bytes)
    }

    /// A number of 8 bytes when `wide`, else of 4.
    fn number(&mut self, wide: bool, what: &str) -> Result<u64, LaxFault> {
        if wide {
            self.take(what).map(u64::from_le_bytes)
        } else {
            self.u32(what).map(u64::from)
        }
    }

    fn signature(&mut self, expected: &[u8; 4]) -> Result<(), LaxFault> {
        let name = String::from_utf8_lossy(expected);
        let found = self.take::<4>(&format!("the signature {name}"))?;
        if found == *expected {
            Ok(())
        } else {
            fault(format!(
                "it holds '{}' where the signature {name} is expected",
                found.escape_ascii()
            ))
        }
    }

    fn version(&mut self, part: &str, newest: u32) -> Result<u32, LaxFault> {
        let version = self.u32(part)?;
        if version <= newest {
            Ok(version)
        } else {
            fault(format!("version {version} of {part} is not known"))
        }
    }
}

impl LaxIndex {
    /// Parses the bytes of a `.lax` file (`LASindex::read`). Bytes after the
    /// last cell are ignored, as LASlib ignores them.
    ///
    /// # Errors
    ///
    /// Bytes that are not an index or end within it; a tree of more than 15
    /// levels, or whose edges are not finite, not in order, or so large that
    /// the middle between two is not finite; a cell that is
    /// not of the tree, listed twice, or listed with one above it, which
    /// holds its points already; an interval that ends before it
    /// starts; a version or a kind of tree that no writer writes.
    pub fn parse(bytes: &[u8]) -> Result<Self, LaxFault> {
        let mut b = Bytes {
            rest: bytes,
            length: bytes.len(),
        };
        b.signature(b"LASX")?;
        b.version("the index", 0)?;
        b.signature(b"LASS")?;
        if b.u32("the kind of spatial structure")? != 0 {
            return fault("its spatial structure is not a quadtree");
        }
        // The first files have no signature before the number of levels.
        let word = b.take::<4>("the quadtree")?;
        let levels = if word == *b"LASQ" {
            b.version("the quadtree", 0)?;
            b.u32("the number of levels")?
        } else {
            u32::from_le_bytes(word)
        };
        if levels > MAX_LEVELS {
            return fault(format!(
                "its quadtree has {levels} levels, more than {MAX_LEVELS}"
            ));
        }
        // LASlib writes 0 in both, and does not look at them when it reads.
        if b.u32("the quadtree")? != 0 {
            return fault("its quadtree is a part of another");
        }
        b.u32("the quadtree")?;
        let mut edge = || b.take("the edges of the quadtree").map(f32::from_le_bytes);
        let [xmin, xmax, ymin, ymax] = [edge()?, edge()?, edge()?, edge()?];
        // Up to half the largest `f32`, so that the sum of two edges, taken
        // for the middle of a cell, is finite: no point is beyond it.
        let finite = [xmin, xmax, ymin, ymax]
            .iter()
            .all(|v| v.abs() <= f32::MAX / 2.0);
        if !finite || xmin > xmax || ymin > ymax {
            return fault(format!(
                "the edges of its quadtree are {xmin} to {xmax} and {ymin} to {ymax}"
            ));
        }
        let tree = Quadtree::new(levels, [xmin, ymin, xmax, ymax]);

        b.signature(b"LASV")?;
        let wide = b.version("the intervals", 1)? == 1;
        let count = b.u32("the number of cells")?;
        let mut found: Vec<(Place, u32, Cell)> = Vec::new();
        let mut intervals = Vec::new();
        // Nothing is reserved for the counts: each cell and each interval
        // kept was read from bytes of its own.
        for _ in 0..count {
            let index = b.u32("a cell")?;
            if index > tree.max_index() {
                return fault(format!(
                    "it lists the cell {index}, beyond the last one of its quadtree, {}",
                    tree.max_index()
                ));
            }
            let held = b.u32("a cell")?;
            let points = b.number(wide, "a cell")?;
            let start = intervals.len();
            for _ in 0..held {
                let first = b.number(wide, "an interval")?;
                let last = b.number(wide, "an interval")?;
                if last < first {
                    return fault(format!(
                        "an interval of the cell {index} ends at record {last}, before its \
                         start {first}"
                    ));
                }
                if last == u64::MAX {
                    return fault(format!("an interval of the cell {index} has no end"));
                }
                intervals.push((first, last));
            }
            let cell = Cell {
                points,
                intervals: start..intervals.len(),
            };
            found.push((tree.place(index), index, cell));
        }
        found.sort_unstable_by_key(|c| c.0);
        if let Some(twice) = found.windows(2).find(|w| w[0].0 == w[1].0) {
            return fault(format!("it lists the cell {} twice", twice[0].1));
        }
        // A cell sorts just before those below it.
        if let Some(nested) = found.windows(2).find(|w| w[0].0.covers(w[1].0)) {
            return fault(format!(
                "it lists the cell {} and the cell {} above it",
                nested[1].1, nested[0].1
            ));
        }
        Ok(Self {
            tree,
            places: found.iter().map(|c| c.0).collect(),
            cells: found.into_iter().map(|c| c.2).collect(),
            intervals,
            is_inside: false,
        })
    }

    /// Whether the index can be that of a file of `points` records whose
    /// header declares the box `[xmin, ymin, xmax, ymax]`: its intervals
    /// hold every record of the file and no other, its cells count each
    /// record once, and its tree is a square that covers the box, within the
    /// rounding of its `f32` edges. An index that LASlib made of the file always does, unless
    /// the header changed since.
    ///
    /// Two files of the same number of points in the same box pass for each
    /// other here; [`LasFile::read_candidates`] tells most of them apart. A
    /// damage to the number of a cell can pass too.
    ///
    /// # Errors
    ///
    /// What does not fit.
    pub fn check(&self, points: u64, bounds: [f64; 4]) -> Result<(), LaxFault> {
        let mut all = self.intervals.clone();
        all.sort_unstable();
        // The records before `next` are held.
        let mut next = 0;
        for (first, last) in all {
            if first > next {
                break;
            }
            next = next.max(last + 1);
        }
        let end = self.intervals.iter().map(|i| i.1 + 1).max().unwrap_or(0);
        if end > points {
            return fault(format!(
                "its intervals end at record {end}, the file holds {points}"
            ));
        }
        if next < points {
            return fault(format!(
                "no interval holds the record {next} of the {points} of the file"
            ));
        }
        let counted = self
            .cells
            .iter()
            .fold(0u64, |n, c| n.saturating_add(c.points));
        if counted != points {
            return fault(format!(
                "its cells count {counted} points, the file holds {points}"
            ));
        }
        self.tree.fits(bounds)
    }

    /// The records to read for a region, so that every point of the file
    /// that lies in it or on its edge is read (`LASindex::intersect_rectangle`
    /// and `intersect_circle`): the intervals of the cells it touches, joined
    /// when they are at most [`THRESHOLD`] apart. Those of a single cell are
    /// given as they are, joined only where they overlap.
    ///
    /// The region is tested on the coordinates that the file has. Points read
    /// into another scale and offset are rounded into them first and can
    /// enter the region so: [`LasFile::candidates`] takes that into account.
    pub fn candidates(&self, region: &Region) -> Candidates {
        self.within_reach(region, [None; 2])
    }

    /// The candidates of a region for points that move by at most `moved`
    /// along X and Y before it is tested on them ([`Conversion::moves`]), and
    /// by the rounding of coordinates as large as those of the region.
    fn within_reach(&self, region: &Region, moved: [Option<f64>; 2]) -> Candidates {
        let largest = region.largest();
        let reach = [0, 1].map(|axis| {
            moved[axis].map_or(0.0, |moved| moved + ROUNDINGS * (largest[axis] + moved))
        });
        let mut touched: Vec<(usize, Bounds)> = Vec::new();
        self.tree
            .touched(&self.places, region, reach, &mut |cell, b| {
                touched.push((cell, b));
            });
        let of = |cell: usize| &self.intervals[self.cells[cell].intervals.clone()];
        let count = touched.iter().map(|t| of(t.0).len()).sum();
        let mut intervals: Vec<Interval> = Vec::with_capacity(count);
        let mut members = Vec::with_capacity(2 * count);
        for (k, t) in touched.iter().enumerate() {
            for &(first, last) in of(t.0) {
                members.push((first, k));
                members.push((last, k));
                intervals.push((first, last));
            }
        }
        let bounds: Vec<Bounds> = touched.into_iter().map(|t| t.1).collect();
        members.sort_unstable();
        intervals.sort_unstable();
        let threshold = if bounds.len() > 1 { THRESHOLD } else { 0 };
        let mut joined: Vec<Range<u64>> = Vec::new();
        for (first, last) in intervals {
            match joined.last_mut() {
                // `end` is one past the last record.
                Some(r) if first < r.end.saturating_add(threshold) => r.end = r.end.max(last + 1),
                _ => joined.push(first..last + 1),
            }
        }
        Candidates {
            intervals: joined,
            members,
            bounds,
            moved,
            is_inside: self.is_inside,
        }
    }
}

/// Whether an output can take the place of what is at `path`, as `write_lax` with
/// `overwrite` tries it: a regular file that the user may write to. It is opened, and
/// nothing is written.
fn can_be_replaced(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|found| found.is_file())
        && std::fs::OpenOptions::new().write(true).open(path).is_ok()
}

impl LasFile {
    /// The index in the `.lax` file beside a local file or, when there is none, that
    /// inside a LAZ file (IO-71), if there is one
    /// that can be used, and otherwise the warning that says why it is not:
    /// it is not a regular file or cannot be read, is longer than an index of
    /// so many points can be, is malformed ([`LaxIndex::parse`]) or does not
    /// fit this file ([`LaxIndex::check`]). A file without index gives neither,
    /// and so does a remote one, whose directory is not probed (IO-48).
    /// Without index the file is decoded whole and its points filtered by
    /// position (IO-49), which loses none.
    pub fn lax_index(&self) -> (Option<LaxIndex>, Option<Warning>) {
        let Location::Local(path) = self.location() else {
            return (None, None);
        };
        let path = path.renamed(|path| path.with_extension("lax"));
        // Opening a pipe would wait for someone to write to it.
        let bytes = match std::fs::metadata(path.on_disk()) {
            Err(e) if e.kind() == ErrorKind::NotFound => return self.index_inside(),
            Err(e) => Err(e.to_string()),
            Ok(m) if !m.is_file() => Err("it is not a regular file".to_owned()),
            Ok(_) => LocalFile::open_local(&path)
                .map_err(|e| e.to_string())
                .and_then(|source| self.index_bytes(&source)),
        };
        let index = bytes.and_then(|bytes| {
            self.fitting_index(&bytes)
                .map_err(|fault| fault.to_string())
        });
        self.index_or_warning(index, Location::Local(path))
    }

    /// The index, or the warning that the one at `at` is not used.
    fn index_or_warning(
        &self,
        index: Result<LaxIndex, String>,
        at: Location,
    ) -> (Option<LaxIndex>, Option<Warning>) {
        match index {
            Ok(index) => (Some(index), None),
            Err(reason) => {
                let is_in_the_way = match &at {
                    Location::Local(path) if at != *self.location() => {
                        !can_be_replaced(&path.on_disk())
                    }
                    _ => false,
                };
                let kind = WarningKind::IndexNotUsed {
                    index: at,
                    reason,
                    is_in_the_way,
                };
                let location = self.location().clone();
                (None, Some(Warning { location, kind }))
            }
        }
    }

    /// As [`lax_index`](Self::lax_index), for the index inside this file.
    fn index_inside(&self) -> (Option<LaxIndex>, Option<Warning>) {
        let bytes = match self.embedded_lax() {
            Ok(None) => return (None, None),
            Ok(Some(range)) => {
                let length = range.end - range.start;
                let most = self.most_index_bytes();
                if length > most {
                    Err(self.too_long(length, most))
                } else {
                    self.source().read(range).map_err(|e| e.to_string())
                }
            }
            Err(e) => Err(e.to_string()),
        };
        let index = bytes.and_then(|bytes| {
            self.fitting_index(&bytes)
                .map_err(|fault| fault.to_string())
        });
        let index = index.map(|index| LaxIndex {
            is_inside: true,
            ..index
        });
        self.index_or_warning(index, self.location().clone())
    }

    /// The most bytes of an index of this file: a cell of 16 bytes and an interval of
    /// 16, the wider form, for each point.
    fn most_index_bytes(&self) -> u64 {
        self.point_count().saturating_mul(32).saturating_add(64)
    }

    fn too_long(&self, length: u64, most: u64) -> String {
        format!(
            "it holds {length} bytes, and an index of {} points holds at most {most}",
            self.point_count()
        )
    }

    /// The bytes of a `.lax` file, when it is not longer than an index of
    /// this file can be.
    fn index_bytes(&self, source: &LocalFile) -> Result<Vec<u8>, String> {
        let most = self.most_index_bytes();
        match source.length() {
            Some(length) if length > most => Err(self.too_long(length, most)),
            _ => source.read_all(most).map_err(|e| e.to_string()),
        }
    }

    /// The index of the bytes of a `.lax` file, when it fits this file.
    fn fitting_index(&self, bytes: &[u8]) -> Result<LaxIndex, LaxFault> {
        let index = LaxIndex::parse(bytes)?;
        let [xmin, ymin, _, xmax, ymax, _] = self.header().bounds();
        index.check(self.point_count(), [xmin, ymin, xmax, ymax])?;
        Ok(index)
    }

    /// The records to read for a region with `selected`, so that every point
    /// that lies in it or on its edge once read is among them: as
    /// [`LaxIndex::candidates`] gives them when the coordinates keep the scale
    /// and offset of the file, and otherwise those of the cells within half a
    /// step of the scale they are read into (DM-14), since rounding carries a
    /// point into the region from there. That half step is a margin where
    /// points are tested on the coordinates of the file (DM-23, D136).
    pub fn candidates(&self, index: &LaxIndex, region: &Region, selected: &Selected) -> Candidates {
        index.within_reach(region, selected.moves())
    }

    /// The records an index gave, grouped in the reads that get them with
    /// each unit of the file fetched and decoded once, in file order: one
    /// read for each chunk of a LAZ file that holds some, one for the whole
    /// of a file read as one sequential unit ([`Unit::is_sequential`]), and,
    /// for an uncompressed file, one for each interval, cut every
    /// [`MAX_READ`] records. They depend on the file and the records alone.
    /// Any number of threads read them at once
    /// ([`read_candidates`](Self::read_candidates)) with `selected`.
    ///
    /// # Errors
    ///
    /// A selection prepared for another file, or one that moves the points
    /// farther than the candidates were asked for
    /// ([`candidates`](Self::candidates)): they may lack some that the
    /// rounding carries into the region, and be none at all. Records beyond
    /// those of the file; those of [`units`](Self::units).
    pub fn candidate_reads(
        &self,
        candidates: &Candidates,
        selected: &Selected,
    ) -> Result<Vec<CandidateRead>, Error> {
        self.check(selected)?;
        self.check_moved(selected.moves(), candidates)?;
        let intervals = candidates.intervals();
        if let Some(last) = intervals.last()
            && last.end > self.point_count()
        {
            return Err(Error::PointRange {
                location: self.location().to_string(),
                range: last.clone(),
                count: self.point_count(),
            });
        }
        let mut reads = Vec::new();
        if intervals.is_empty() {
            return Ok(reads);
        }
        let Some(units) = self.units()? else {
            let start = u64::from(self.header().offset_to_point_data());
            let length = u64::from(self.record_length());
            for r in intervals {
                let mut first = r.start;
                while first < r.end {
                    let end = r.end.min(first.saturating_add(MAX_READ));
                    // Within the file, which was checked to hold them.
                    let at = |record: u64| start.saturating_add(record.saturating_mul(length));
                    let records = first..end;
                    reads.push(CandidateRead {
                        file: Arc::clone(self.token()),
                        unit: Unit::chunk(records.clone(), at(first)..at(end)),
                        records: vec![records],
                    });
                    first = end;
                }
            }
            return Ok(reads);
        };
        for unit in units {
            let own = unit.records();
            let from = intervals.partition_point(|r| r.end <= own.start);
            let to = intervals.partition_point(|r| r.start < own.end);
            // An empty unit has none.
            if from < to {
                reads.push(CandidateRead {
                    file: Arc::clone(self.token()),
                    unit: unit.clone(),
                    records: intervals[from..to]
                        .iter()
                        .map(|r| r.start.max(own.start)..r.end.min(own.end))
                        .collect(),
                });
            }
        }
        Ok(reads)
    }

    /// The points of one of the reads of [`candidate_reads`](Self::candidate_reads),
    /// once they were found where the index says
    /// ([`check_candidates`](Self::check_candidates)): those of its
    /// [`records`](CandidateRead::records), one range after the other. The
    /// unit is fetched whole, or in pieces when the file is one sequential unit
    /// ([`Unit::is_sequential`]), and decoded once, up to the last of them; what
    /// the read holds is those bytes and the points it gives
    /// ([`UnitCursor::of_candidates`](super::UnitCursor::of_candidates) gives
    /// them in batches). They are the points of the region and others, which the caller drops by
    /// their position (DM-23).
    ///
    /// # Errors
    ///
    /// A read of another file. Those of [`check_candidates`](Self::check_candidates) and
    /// [`read`](Self::read).
    pub fn read_candidates(
        &self,
        read: &CandidateRead,
        candidates: &Candidates,
        selected: &Selected,
    ) -> Result<PointCloud, Error> {
        self.check_read(read)?;
        let cloud = match &read.records[..] {
            [range] if !self.is_compressed() => self.read(range.clone(), selected)?,
            ranges => self.read_ranges(&read.unit, ranges, selected)?,
        };
        self.check_candidates(&read.records, &cloud, candidates)?;
        Ok(cloud)
    }

    /// As [`read_candidates`](Self::read_candidates), from the bytes of the
    /// [`unit`](CandidateRead::unit) of `read`, which the caller fetched: this
    /// waits for nothing. Of a sequential unit
    /// [`UnitCursor::of_candidates`](super::UnitCursor::of_candidates) gives them.
    ///
    /// # Errors
    ///
    /// Those of [`read_candidates`](Self::read_candidates) but those of the
    /// source, and those of [`decode`](Self::decode).
    pub fn decode_candidates(
        &self,
        read: &CandidateRead,
        bytes: &[u8],
        candidates: &Candidates,
        selected: &Selected,
    ) -> Result<PointCloud, Error> {
        self.check_read(read)?;
        let cloud = if self.is_compressed() {
            self.decode_ranges(&read.unit, bytes, &read.records, selected)?
        } else {
            // An interval, every record of which is a candidate.
            self.decode(&read.unit, bytes, selected)?
        };
        self.check_candidates(&read.records, &cloud, candidates)?;
        Ok(cloud)
    }

    /// That `read` was made for this file.
    pub(super) fn check_read(&self, read: &CandidateRead) -> Result<(), Error> {
        if Arc::ptr_eq(&read.file, self.token()) {
            Ok(())
        } else {
            Err(self.invalid(None, "the read was made for another file".into()))
        }
    }

    /// Checks that points of this file lie where the index that gave
    /// `candidates` says: `cloud` holds those of the records `records`, one
    /// range after the other, however they were read, those of a unit
    /// decoded by [`decode`](Self::decode) among others. The records need
    /// not be candidates: those that are not are not looked at.
    ///
    /// The first and the last record of each interval of a cell are points
    /// of the cell, within one stored unit of the file, for an index that was
    /// made with other roundings, and what reading them into another scale
    /// moved them by.
    ///
    /// # Errors
    ///
    /// [`Error::IndexMismatch`] when a point does not lie there: the index
    /// was made for another file, or for this one before its points were
    /// moved or put in another order. The records it gives may then miss
    /// points of the region, those read before included; the file is to be
    /// read without it. A cloud of another number of points than `records`,
    /// or read into a scale and offset that move its points farther than the
    /// candidates were asked for ([`candidates`](Self::candidates)), which
    /// may lack some that the rounding carries into the region.
    pub fn check_candidates(
        &self,
        records: &[Range<u64>],
        cloud: &PointCloud,
        candidates: &Candidates,
    ) -> Result<(), Error> {
        let count = records
            .iter()
            .fold(0u64, |n, r| n.saturating_add(r.end.saturating_sub(r.start)));
        if count != cloud.len() as u64 {
            let reason = format!("{} points were given for {count} records", cloud.len());
            return Err(self.invalid(None, reason));
        }
        let (own, to) = (self.schema().coordinates(), cloud.schema().coordinates());
        let moved = [0, 1].map(|axis| Conversion::new(own[axis], to[axis]).moves(to[axis]));
        self.check_moved(moved, candidates)?;
        let tolerance =
            [0, 1].map(|axis| own[axis].scale().abs() + moved[axis].unwrap_or_default());
        match candidates.misplaced(records, cloud, tolerance) {
            None => Ok(()),
            Some((record, x, y)) => Err(Error::IndexMismatch {
                location: self.location().to_string(),
                record,
                x,
                y,
                is_inside: candidates.is_inside,
            }),
        }
    }

    /// That points moved by at most `moved` along X and Y are no farther from
    /// where the file has them than the candidates allow for.
    fn check_moved(&self, moved: [Option<f64>; 2], candidates: &Candidates) -> Result<(), Error> {
        // `None`, no change at all, is less than any move, one of 0 included.
        if (0..2).all(|axis| moved[axis] <= candidates.moved[axis]) {
            return Ok(());
        }
        Err(self.invalid(
            None,
            "its records were selected for a region of points read into another scale and \
             offset, and points that rounding carries into the region may not be among them"
                .into(),
        ))
    }
}

#[cfg(all(test, not(miri)))]
mod tests {
    use std::io::Write;
    use std::path::Path;
    use std::sync::Arc;

    use super::*;

    /// A `.lax` file that grows between the look at its length and the read
    /// of its bytes, past what an index can be: never more than the maximum is
    /// read of it, it changed and is no index (IO-5), which is a warning and no
    /// error of the run.
    #[test]
    fn an_index_that_grows_while_it_is_read() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/data/lasr");
        let file = LocalFile::open(data.join("Example.las")).unwrap();
        let file = LasFile::open(Arc::new(file)).unwrap();
        let most = file.point_count() as usize * 32 + 64;
        let dir = crate::scratch::fresh_dir(std::env::temp_dir(), "grows");
        let path = dir.join("a.lax");
        for length in [100, most, most + 1] {
            std::fs::write(&path, vec![7; length]).unwrap();
            let source = LocalFile::open(&path).unwrap();
            let mut end = std::fs::File::options().append(true).open(&path).unwrap();
            end.write_all(&vec![8; 2 * most]).unwrap();
            // Windows may tell of a write only then.
            drop(end);
            let reason = file.index_bytes(&source).unwrap_err();
            let says = if length <= most {
                "the file changed while it was read"
            } else {
                "it holds 1025 bytes, and"
            };
            assert!(reason.contains(says), "{reason}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
