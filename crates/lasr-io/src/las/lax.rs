//! The spatial index of a `.lax` file (IO-48): which intervals of the point
//! records of a LAS or LAZ file hold the points of a region.
//!
//! Ported from LASzip as lasR vendors it at the reference commit `c16f7aa9`,
//! tag `v0.23` (Apache-2.0, (c) 2007-2022 rapidlasso GmbH): the reading of
//! the file and the merging of intervals from `lasindex.cpp`,
//! `lasquadtree.cpp` and `lasinterval.cpp` of `src/vendor/LASzip`, and
//! `FileExtSet` of `mydefs.cpp`; the writing of an index is not ported
//! (IO-51). See `THIRD_PARTY.md`.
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
//! LASlib would lose points (V85 and V86 of the specification):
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
//! - an index that is malformed, or that does not fit its file
//!   ([`LaxIndex::check`], [`LasFile::read_candidates`]), is not used.
//!
//! Every record LASlib selects is selected here, but for a box without width
//! or height that lies on a cell line: LASlib gives the cell before the line,
//! this module the one after it, where the points on the line are.

mod quadtree;

use std::fmt;
use std::io::ErrorKind;
use std::ops::Range;

use lasr_core::cloud::PointCloud;

use self::quadtree::{Bounds, MAX_LEVELS, Place, Quadtree};
use super::file::{LasFile, Selected};
use super::region::Region;
use crate::error::Error;
use crate::location::Location;
use crate::source::{ByteSource, LocalFile};
use crate::warning::{Warning, WarningKind};

/// Two intervals of a query are read as one when the first record of the
/// second is at most this far from the last record of the first: 999 records
/// between them (`LASinterval`, whose default no reader changes).
pub const THRESHOLD: u64 = 1000;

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

    /// Whether the points of the records `range`, read into `cloud`, lie
    /// where the index says: the first and the last record of each interval
    /// of a cell are points of the cell. A coordinate may be one stored unit
    /// off, for an index computed with other roundings.
    ///
    /// Returns the first record that does not, with its position.
    fn misplaced(&self, range: Range<u64>, cloud: &PointCloud) -> Option<(u64, f64, f64)> {
        let [sx, sy, _] = cloud.schema().coordinates();
        let (tx, ty) = (sx.scale().abs(), sy.scale().abs());
        let from = self.members.partition_point(|m| m.0 < range.start);
        self.members[from..]
            .iter()
            .take_while(|m| m.0 < range.end)
            .find_map(|&(record, cell)| {
                let i = usize::try_from(record - range.start).ok()?;
                let x = sx.coordinate(*cloud.x().get(i)?);
                let y = sy.coordinate(*cloud.y().get(i)?);
                let [xmin, ymin, xmax, ymax] = self.bounds[cell];
                let inside = xmin - tx <= x && x <= xmax + tx && ymin - ty <= y && y <= ymax + ty;
                (!inside).then_some((record, x, y))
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
        let root = self.tree.root().map(f64::from);
        // LASlib rounds an edge to `f32` at most three times.
        let largest = root.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let slack = 4.0 * f64::from(f32::EPSILON) * largest;
        for axis in 0..2 {
            let (low, high) = (root[axis], root[axis + 2]);
            if bounds[axis] < low - slack || bounds[axis + 2] > high + slack {
                return fault(format!(
                    "its quadtree covers {low} to {high} in {}, the header of the file declares \
                     {} to {}",
                    ["X", "Y"][axis],
                    bounds[axis],
                    bounds[axis + 2]
                ));
            }
        }
        let (width, height) = (root[2] - root[0], root[3] - root[1]);
        if (width - height).abs() > 2.0 * slack {
            return fault(format!(
                "its quadtree is {width} by {height}, and that of LASlib is a square"
            ));
        }
        Ok(())
    }

    /// The records to read for a region, so that every point of the file
    /// that lies in it or on its edge is read (`LASindex::intersect_rectangle`
    /// and `intersect_circle`): the intervals of the cells it touches, joined
    /// when they are at most [`THRESHOLD`] apart. Those of a single cell are
    /// given as they are, joined only where they overlap.
    pub fn candidates(&self, region: &Region) -> Candidates {
        let mut touched: Vec<(usize, Bounds)> = Vec::new();
        self.tree.touched(&self.places, region, &mut |cell, b| {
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
        }
    }
}

impl LasFile {
    /// The index in the `.lax` file beside a local file, if there is one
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
        let path = path.with_extension("lax");
        // Opening a pipe would wait for someone to write to it.
        let bytes = match std::fs::metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return (None, None),
            Err(e) => Err(e.to_string()),
            Ok(m) if !m.is_file() => Err("it is not a regular file".to_owned()),
            Ok(_) => LocalFile::open(&path)
                .map_err(|e| e.to_string())
                .and_then(|source| self.index_bytes(&source)),
        };
        let index = bytes.and_then(|bytes| {
            self.fitting_index(&bytes)
                .map_err(|fault| fault.to_string())
        });
        match index {
            Ok(index) => (Some(index), None),
            Err(reason) => {
                let kind = WarningKind::IndexNotUsed {
                    index: Location::Local(path),
                    reason,
                };
                let location = self.location().clone();
                (None, Some(Warning { location, kind }))
            }
        }
    }

    /// The bytes of a `.lax` file, when it is not longer than an index of
    /// this file can be: a cell of 16 bytes and an interval of 16, the wider
    /// form, for each point.
    fn index_bytes(&self, source: &LocalFile) -> Result<Vec<u8>, String> {
        let most = self.point_count().saturating_mul(32).saturating_add(64);
        match source.length() {
            Some(length) if length > most => Err(format!(
                "it holds {length} bytes, and an index of {} points holds at most {most}",
                self.point_count()
            )),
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

    /// The points of the records `range` that an index gave for a region:
    /// one of its [`Candidates::intervals`] or a part of one, read as
    /// [`read`](Self::read) reads it, once the points were found where the
    /// index says. They are those of the region and others, which the caller
    /// drops by their position (DM-23).
    ///
    /// # Errors
    ///
    /// [`Error::IndexMismatch`] when a point does not lie where the index
    /// says: the index was made for another file, or for this one before its
    /// points were moved or put in another order. The records it gives may
    /// then miss points of the region, those read before included; the file
    /// is to be read without it. And the errors of [`read`](Self::read).
    pub fn read_candidates(
        &self,
        range: Range<u64>,
        candidates: &Candidates,
        selected: &Selected,
    ) -> Result<PointCloud, Error> {
        let cloud = self.read(range.clone(), selected)?;
        match candidates.misplaced(range, &cloud) {
            None => Ok(cloud),
            Some((record, x, y)) => Err(Error::IndexMismatch {
                location: self.location().to_string(),
                record,
                x,
                y,
            }),
        }
    }
}

#[cfg(all(test, not(miri)))]
mod tests {
    use std::io::Write;
    use std::path::Path;
    use std::sync::Arc;

    use super::*;

    /// A `.lax` file that grows between the look at its length and the read
    /// of its bytes, past what an index can be: the bytes it had when it was
    /// opened are read, never more than the maximum, and none is an error of
    /// the run.
    #[test]
    fn an_index_that_grows_while_it_is_read() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/data/lasr");
        let file = LocalFile::open(data.join("Example.las")).unwrap();
        let file = LasFile::open(Arc::new(file)).unwrap();
        let most = file.point_count() as usize * 32 + 64;
        let path = std::env::temp_dir().join(format!("lasr-grows-{}.lax", std::process::id()));
        for length in [100, most, most + 1] {
            std::fs::write(&path, vec![7; length]).unwrap();
            let source = LocalFile::open(&path).unwrap();
            let mut end = std::fs::File::options().append(true).open(&path).unwrap();
            end.write_all(&vec![8; 2 * most]).unwrap();
            let read = file.index_bytes(&source);
            if length <= most {
                assert_eq!(read, Ok(vec![7; length]));
                // No index, which is a warning.
                assert!(file.fitting_index(&vec![7; length]).is_err());
            } else {
                let reason = read.unwrap_err();
                assert!(reason.starts_with("it holds 1025 bytes, and"), "{reason}");
            }
        }
        std::fs::remove_file(&path).unwrap();
    }
}
