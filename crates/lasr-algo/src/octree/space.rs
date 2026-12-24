//! The cube of an octree, its octants, and which of them holds a point.

use lasr_core::attribute::Scaling;

use super::integer;

/// An octant: its depth, 0 for the root, and its place along X, Y and Z among
/// those of that depth. Keys are ordered by depth, then X, Y and Z.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    /// The depth.
    pub depth: u32,
    /// The place along X, from 0, below 2 to the power of the depth.
    pub x: u32,
    /// The place along Y.
    pub y: u32,
    /// The place along Z.
    pub z: u32,
}

impl Key {
    /// The root.
    pub const ROOT: Self = Self {
        depth: 0,
        x: 0,
        y: 0,
        z: 0,
    };

    /// One of the eight octants below: the upper half along X, Y and Z for bit 2,
    /// 1 and 0 of `i`, so that they follow each other as their keys do.
    pub fn child(self, i: u32) -> Self {
        Self {
            depth: self.depth + 1,
            x: 2 * self.x + (i >> 2 & 1),
            y: 2 * self.y + (i >> 1 & 1),
            z: 2 * self.z + (i & 1),
        }
    }

    /// The octant above; `None` for the root.
    pub fn parent(self) -> Option<Self> {
        Some(Self {
            depth: self.depth.checked_sub(1)?,
            x: self.x / 2,
            y: self.y / 2,
            z: self.z / 2,
        })
    }

    /// The octant of a depth that this one is or lies in; `None` when it is above.
    pub fn above(self, depth: u32) -> Option<Self> {
        let up = self.depth.checked_sub(depth)?;
        Some(Self {
            depth,
            x: self.x >> up,
            y: self.y >> up,
            z: self.z >> up,
        })
    }

    fn along(self, axis: usize) -> u32 {
        [self.x, self.y, self.z][axis]
    }
}

/// The cube of the root, and how the stored coordinates of a point become a
/// place in it. The edges of octants are computed as readers do, with one rounded
/// product and sum, so that an edge is the same number for all octants at it, and
/// a point is on the side of it that every reader sees. A point on an edge
/// belongs to the upper octant.
#[derive(Clone, Debug, PartialEq)]
pub struct Space {
    coordinates: [Scaling; 3],
    center: [f64; 3],
    halfsize: f64,
}

impl Space {
    /// The smallest cube around the box `[xmin, ymin, zmin, xmax, ymax, zmax]`,
    /// for points of these scales. A box without a size, that of one point or of
    /// none, gets a cube of one step of the largest scale.
    pub fn around(bounds: [f64; 6], coordinates: [Scaling; 3]) -> Self {
        let center = std::array::from_fn(|axis| bounds[axis] / 2.0 + bounds[axis + 3] / 2.0);
        let step = coordinates.iter().map(|s| s.scale().abs());
        let halfsize = (0..3)
            .map(|axis| bounds[axis + 3] / 2.0 - bounds[axis] / 2.0)
            .chain(step.map(|step| step / 2.0))
            .fold(0.0, f64::max);
        let mut space = Self {
            coordinates,
            center,
            halfsize,
        };
        // The centre and the edges are rounded.
        let ulp = center.iter().fold(halfsize, |most, c| c.abs().max(most)) * f64::EPSILON;
        while !space.holds(bounds) {
            space.halfsize += ulp;
        }
        space
    }

    /// The centre of the cube.
    pub fn center(&self) -> [f64; 3] {
        self.center
    }

    /// Half its side.
    pub fn halfsize(&self) -> f64 {
        self.halfsize
    }

    /// Whether a box lies in the cube, sides included.
    pub fn holds(&self, bounds: [f64; 6]) -> bool {
        let cube = self.cube(Key::ROOT);
        (0..3).all(|axis| cube[axis] <= bounds[axis] && bounds[axis + 3] <= cube[axis + 3])
    }

    /// The cube of an octant, `[xmin, ymin, zmin, xmax, ymax, zmax]`.
    pub fn cube(&self, key: Key) -> [f64; 6] {
        std::array::from_fn(|i| {
            let k = f64::from(key.along(i % 3)) + (i / 3) as f64;
            self.center[i % 3] - self.halfsize + k * self.size(key.depth)
        })
    }

    /// The side of the octants of a depth.
    pub(super) fn size(&self, depth: u32) -> f64 {
        2.0 * self.halfsize / f64::from(depth).exp2()
    }

    /// The lower edge of an octant along an axis.
    pub(super) fn edge(&self, key: Key, axis: usize) -> f64 {
        self.cube(key)[axis]
    }

    /// The edges between the octants below one.
    pub(super) fn middle(&self, key: Key) -> [f64; 3] {
        let upper = self.cube(key.child(7));
        [upper[0], upper[1], upper[2]]
    }

    /// Which of the octants below holds a point, of [`Self::middle`].
    pub(super) fn child(&self, middle: [f64; 3], record: &[u8]) -> u32 {
        (0..3).fold(0, |i, axis| {
            i << 1 | u32::from(self.coordinate(record, axis) >= middle[axis])
        })
    }

    /// A coordinate of a point.
    pub(super) fn coordinate(&self, record: &[u8], axis: usize) -> f64 {
        self.coordinates[axis].coordinate(integer(record, 4 * axis))
    }
}
