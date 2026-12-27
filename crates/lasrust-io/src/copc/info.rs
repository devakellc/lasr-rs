//! The COPC info record: the cube of the octree and where the root page of
//! the hierarchy is (IO-32).

use std::ops::Range;

use lasrust_core::record::Record;

use super::hierarchy::{ENTRY, VoxelKey};
use super::write::Octree;
use crate::error::Error;
use crate::las::{LasFile, LasHeader};

/// The user ID of the records of COPC.
pub(super) const USER: &str = "copc";
/// The record ID of the info record.
pub(super) const INFO: u16 = 1;
/// The bytes of its payload.
pub(super) const SIZE: usize = 160;
/// The bytes of a LAS 1.4 header, which the info record follows.
const HEADER: u16 = 375;

/// Whether a file is COPC (IO-32): LAZ of version 1.4 whose first
/// variable-length record, right after a header of 375 bytes, is the COPC
/// info record. A file that has that record elsewhere, or that is not
/// compressed, is a LAS or LAZ file like any other.
pub fn is_copc(file: &LasFile) -> bool {
    has_info(file.header(), file.records())
}

/// [`is_copc`], of a file whose header and variable-length records are these.
pub(crate) fn has_info(header: &LasHeader, records: &[Record]) -> bool {
    header.version() == (1, 4)
        && header.header_size() == HEADER
        && header.is_compressed()
        && records.first().is_some_and(|r| r.is(USER, INFO))
}

/// What the COPC info record says.
#[derive(Clone, Debug, PartialEq)]
pub struct CopcInfo {
    center: [f64; 3],
    halfsize: f64,
    spacing: f64,
    root: Range<u64>,
    gps_time: [f64; 2],
}

impl CopcInfo {
    /// Reads the info record of a file, `None` when it is not COPC
    /// ([`is_copc`]).
    ///
    /// # Errors
    ///
    /// A COPC file of another point format than 6, 7 and 8 (IO-32);
    /// [`Error::CopcHierarchy`] for an info record that is short, gives no
    /// cube, or gives a root page that is not a whole number of entries.
    pub fn of(file: &LasFile) -> Result<Option<Self>, Error> {
        if !is_copc(file) {
            return Ok(None);
        }
        let format = file.header().point_format().id();
        if !(6..=8).contains(&format) {
            return Err(Error::UnsupportedLas {
                location: file.location().to_string(),
                reason: format!(
                    "it is marked as COPC, and its point format is {format}, where COPC has the \
                     formats 6, 7 and 8"
                ),
            });
        }
        let payload = file
            .records()
            .first()
            .and_then(|r| r.payload.bytes())
            .unwrap_or_default();
        // The header, then the 54 bytes of the header of the record.
        let at = u64::from(HEADER) + 54;
        // Of the hierarchy, whose cube and root page it gives (D84).
        let invalid = |offset: u64, reason: String| Error::CopcHierarchy {
            location: file.location().to_string(),
            offset,
            reason,
        };
        if payload.len() < SIZE {
            return Err(invalid(
                at,
                format!(
                    "its COPC info record is {} bytes long, less than {SIZE}",
                    payload.len()
                ),
            ));
        }
        let word = |i: usize| -> [u8; 8] {
            let mut b = [0; 8];
            b.copy_from_slice(&payload[8 * i..8 * i + 8]);
            b
        };
        let f = |i| f64::from_le_bytes(word(i));
        let u = |i| u64::from_le_bytes(word(i));
        let (center, halfsize) = ([f(0), f(1), f(2)], f(3));
        // Finite edges and size; a half size of 0 is the cube of one point.
        let whole = (2.0 * halfsize).is_finite()
            && halfsize >= 0.0
            && center
                .iter()
                .all(|c| (c - halfsize).is_finite() && (c + halfsize).is_finite());
        if !whole {
            return Err(invalid(
                at,
                format!(
                    "its COPC info record gives no cube: centre {}, {}, {}, half size {halfsize}",
                    center[0], center[1], center[2]
                ),
            ));
        }
        let (start, size) = (u(5), u(6));
        let end = start.checked_add(size);
        let Some(end) = end.filter(|_| size.is_multiple_of(ENTRY as u64)) else {
            return Err(invalid(
                at + 40,
                format!(
                    "the root page of its COPC hierarchy, at {start}, is {size} bytes long, not a \
                     whole number of entries of {ENTRY} bytes within a file"
                ),
            ));
        };
        Ok(Some(Self {
            center,
            halfsize,
            spacing: f(4),
            root: start..end,
            gps_time: [f(7), f(8)],
        }))
    }

    /// The centre of the cube of the root node.
    pub fn center(&self) -> [f64; 3] {
        self.center
    }

    /// Half the length of an edge of that cube.
    pub fn halfsize(&self) -> f64 {
        self.halfsize
    }

    /// The space between the points of the root node, halved at each depth,
    /// as the file gives it: nothing is read by it.
    pub fn spacing(&self) -> f64 {
        self.spacing
    }

    /// The smallest and the largest GPS time, as the file gives them.
    pub fn gps_time(&self) -> [f64; 2] {
        self.gps_time
    }

    /// Where the root page of the hierarchy is in the file.
    pub fn root_page(&self) -> Range<u64> {
        self.root.clone()
    }

    /// The cube of a node, `[xmin, ymin, zmin, xmax, ymax, zmax]`. An edge
    /// that two nodes share, or a node and its parent, is the same number for
    /// both, and the cube of a node lies in that of its parent: the size of a
    /// node is exact, and only one product and one sum are rounded.
    pub fn cube(&self, key: VoxelKey) -> [f64; 6] {
        cube(self.center, self.halfsize, key)
    }

    /// The info record of a file that is written: its root page is at `root`.
    pub(super) fn made(octree: &Octree, root: Range<u64>, gps_time: [f64; 2]) -> Self {
        Self {
            center: octree.center,
            halfsize: octree.halfsize,
            spacing: octree.spacing,
            root,
            gps_time,
        }
    }

    /// The payload of the info record: what [`of`](Self::of) reads, and
    /// reserved bytes of 0.
    pub(super) fn payload(&self) -> [u8; SIZE] {
        let [x, y, z] = self.center;
        let words = [x, y, z, self.halfsize, self.spacing]
            .map(f64::to_bits)
            .into_iter()
            .chain([self.root.start, self.root.end - self.root.start])
            .chain(self.gps_time.map(f64::to_bits));
        let mut payload = [0; SIZE];
        for (to, word) in payload.as_chunks_mut::<8>().0.iter_mut().zip(words) {
            to.copy_from_slice(&word.to_le_bytes());
        }
        payload
    }

    /// Where the points of a node may lie in the plane, `[xmin, ymin, xmax,
    /// ymax]` (IO-34): the cube of the node, grown by `slack` along each axis
    /// and by the rounding of `f64`, and without end on a side that is one
    /// of the root cube.
    ///
    /// A writer chooses the node of a point from its coordinate before it
    /// rounds it to the scale of the file, which can carry it over the edge
    /// of the cube by up to one stored step, and from edges that it computes
    /// in its own way. It puts a point that lies outside the root cube, which
    /// a stale header makes possible (DM-24), in the nearest node. A query
    /// that tests the bare cube loses both kinds without a word. So does one
    /// that forgets that reading into another scale rounds once more (DM-14).
    pub(crate) fn reach(&self, key: VoxelKey, slack: [f64; 2]) -> [f64; 4] {
        let cube = self.cube(key);
        let last = (1u64 << key.depth) - 1;
        let mut reach = [0.0; 4];
        for (axis, k) in [key.x, key.y].into_iter().enumerate() {
            let rounding = rounding(self.center[axis], self.halfsize);
            let slack = slack[axis] + rounding;
            reach[axis] = if k == 0 {
                f64::NEG_INFINITY
            } else {
                cube[axis] - slack
            };
            reach[axis + 2] = if u64::from(k) == last {
                f64::INFINITY
            } else {
                cube[axis + 3] + slack
            };
        }
        reach
    }
}

/// The cube of a node of the octree of this cube ([`CopcInfo::cube`]).
pub(super) fn cube(center: [f64; 3], halfsize: f64, key: VoxelKey) -> [f64; 6] {
    let size = 2.0 * halfsize / f64::from(key.depth).exp2();
    let mut cube = [0.0; 6];
    for (axis, k) in [key.x, key.y, key.z].into_iter().enumerate() {
        let low = center[axis] - halfsize;
        cube[axis] = low + f64::from(k) * size;
        cube[axis + 3] = low + (f64::from(k) + 1.0) * size;
    }
    cube
}

/// How far the edges of a cube may be off along an axis, by the rounding of
/// `f64`.
pub(super) fn rounding(center: f64, halfsize: f64) -> f64 {
    8.0 * f64::EPSILON * (center.abs() + halfsize)
}

/// How far the box `[xmin, ymin, xmax, ymax]` of a header reaches beyond the
/// root cube along X or Y, when that is more than `step`, a stored step of
/// each axis, and the rounding of `f64`. NaN edges reach nowhere.
pub(super) fn beyond_cube(info: &CopcInfo, bounds: [f64; 4], step: [f64; 2]) -> Option<f64> {
    let cube = info.cube(VoxelKey::ROOT);
    let mut most: Option<f64> = None;
    for axis in 0..2 {
        let rounding = rounding(info.center[axis], info.halfsize);
        for by in [cube[axis] - bounds[axis], bounds[axis + 2] - cube[axis + 3]] {
            if by > step[axis] + rounding && most.is_none_or(|m| by > m) {
                most = Some(by);
            }
        }
    }
    most
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(center: f64, halfsize: f64) -> CopcInfo {
        CopcInfo {
            center: [center; 3],
            halfsize,
            spacing: 1.0,
            root: 0..0,
            gps_time: [0.0; 2],
        }
    }

    fn key(depth: u32, x: u32, y: u32, z: u32) -> VoxelKey {
        VoxelKey { depth, x, y, z }
    }

    #[test]
    fn the_cubes_of_the_children_fill_that_of_their_parent() {
        assert_eq!(
            info(8.0, 8.0).cube(key(2, 1, 2, 3)),
            [4.0, 8.0, 12.0, 8.0, 12.0, 16.0]
        );
        // Whatever the rounding: a cube of awkward numbers, down to the
        // deepest key.
        let info = info(500_031.995, 15.994999999995343);
        let mut parent = key(0, 0, 0, 0);
        for depth in 1..=31 {
            let low = key(depth, 2 * parent.x, 2 * parent.y, 2 * parent.z);
            let high = key(depth, low.x + 1, low.y + 1, low.z + 1);
            let (p, l, h) = (info.cube(parent), info.cube(low), info.cube(high));
            for axis in 0..3 {
                assert_eq!(l[axis], p[axis], "{depth}");
                assert_eq!(l[axis + 3], h[axis], "{depth}");
                assert_eq!(h[axis + 3], p[axis + 3], "{depth}");
            }
            parent = if depth % 3 == 0 { low } else { high };
        }
    }

    #[test]
    fn a_node_reaches_a_step_beyond_its_cube_and_without_end_at_the_edge() {
        let info = info(8.0, 8.0);
        let [xmin, ymin, xmax, ymax] = info.reach(key(2, 1, 0, 0), [0.5, 0.25]);
        assert!((3.499..=3.5).contains(&xmin) && (8.5..8.501).contains(&xmax));
        assert_eq!(ymin, f64::NEG_INFINITY);
        assert!((4.25..4.251).contains(&ymax));
        let [_, _, xmax, ymax] = info.reach(key(2, 3, 3, 0), [0.5, 0.25]);
        assert_eq!((xmax, ymax), (f64::INFINITY, f64::INFINITY));
        let all = [
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::INFINITY,
        ];
        assert_eq!(info.reach(key(0, 0, 0, 0), [0.0, 0.0]), all);
        // A step finer than the coordinates can tell apart: the rounding of
        // the edges, a few units in the last place, still counts.
        let info = super::tests::info(4_400_016.015, 15.994999999995343);
        let [xmin, _, _, ymax] = info.reach(key(1, 1, 0, 0), [1e-12, 1e-12]);
        let middle = 4_400_016.015f64;
        assert!(xmin <= middle.next_down().next_down() && ymax >= middle.next_up().next_up());
    }
}
