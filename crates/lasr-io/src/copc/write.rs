//! Writing COPC files (IO-65, IO-69): the file of an octree whose nodes are
//! made elsewhere. This module is the boundary between the two.
//!
//! What gives the nodes decides which point goes to which node, merges small
//! nodes, sorts the points of a node and gives the nodes in an order that
//! does not depend on the threads: the chunks of the file are in that order.
//! What writes the file decides
//! everything else: the header and the records, the info record, one LAZ
//! chunk for each node, the chunk table, the hierarchy with an entry of no
//! points for each ancestor that is not given, its pages, and the 32-bit
//! limits of its entries.
//!
//! 1. [`CopcPlan::new`] decides all that does not depend on the points.
//! 2. [`CopcPlan::records`] packs points of a cloud into point records of the
//!    file, uncompressed. They are what the octree routes, spills and sorts.
//! 3. [`CopcPlan::node`] compresses the records of a node to an
//!    [`EncodedNode`], on any thread, piece by piece when they are many.
//! 4. [`CopcWriter`] writes the nodes, and at the end the octree they are of
//!    ([`Octree`]), which may be known only then (IO-68).
//!
//! The bytes of the file are a function of the plan, the octree and the
//! records of its nodes, whatever the number of threads and the pieces.

use std::io::{Seek, Write};
use std::ops::Range;

use lasr_core::{GpsTimeType, PointCloud};

use super::VoxelKey;
use crate::error::Error;
use crate::las::{LasContent, LasOptions, LasPlan, Written};

/// The octree of a file: its cube, and the spacing of the points of its root.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Octree {
    /// The centre of the cube. Every point lies in the cube, sides included.
    pub center: [f64; 3],
    /// Half the side of the cube, finite and above 0, whatever the points.
    pub halfsize: f64,
    /// The side of the cube over the cells that the root is sampled with,
    /// finite and above 0.
    pub spacing: f64,
}

/// What a COPC file is, before its points: LAS 1.4, point format 6, 7 or 8,
/// compressed.
#[derive(Clone, Debug)]
pub struct CopcPlan(LasPlan);

impl CopcPlan {
    /// Plans a file. Of the options, a `pdrf` of 0 to 5 stands for the format
    /// of 6 to 8 with its fields (IO-69), and without one the format is chosen
    /// from the attributes among those three. COPC records of the source are
    /// not passed through.
    ///
    /// # Errors
    ///
    /// A `version` other than 4, a `compressed` that is not set, and what
    /// [`LasPlan::new`] refuses.
    pub fn new(_options: &LasOptions, content: &LasContent<'_>) -> Result<Self, Error> {
        Err(not_built(content.location))
    }

    /// The plan of the file as a LAZ file: its format, the bytes of a record
    /// and its warnings.
    pub fn las(&self) -> &LasPlan {
        &self.0
    }

    /// The point records of the points `points` of a cloud, one after the
    /// other, [`LasPlan::record_length`] bytes each. `times` is as in
    /// [`LasPlan::encode_timed`]. Any number of points, on any thread.
    ///
    /// # Errors
    ///
    /// Those of [`LasPlan::encode_timed`] but for the length of the range.
    pub fn records(
        &self,
        _cloud: &PointCloud,
        _points: Range<usize>,
        _times: Option<GpsTimeType>,
    ) -> Result<Vec<u8>, Error> {
        Err(self.not_built())
    }

    /// Starts to compress the node `key`.
    ///
    /// # Errors
    ///
    /// Those of the codec.
    pub fn node(&self, _key: VoxelKey) -> Result<NodeEncoder, Error> {
        Err(self.not_built())
    }

    /// The most memory that a [`NodeEncoder`] of `points` points holds at its
    /// end (EN-23).
    pub fn encoding_memory(&self, _points: usize) -> u64 {
        0
    }

    fn not_built(&self) -> Error {
        Error::LasNotWritten {
            location: String::new(),
            reason: NOT_BUILT.into(),
        }
    }
}

const NOT_BUILT: &str = "lasr-rs does not write COPC files yet";

fn not_built(location: &crate::location::Location) -> Error {
    Error::LasNotWritten {
        location: location.to_string(),
        reason: NOT_BUILT.into(),
    }
}

/// Compresses the points of one node into one chunk. It holds the compressed
/// bytes and the models of the codec, not the records.
#[derive(Debug)]
pub struct NodeEncoder {
    plan: CopcPlan,
}

impl NodeEncoder {
    /// Adds the next records, whole ones, in the order of the file.
    ///
    /// # Errors
    ///
    /// Bytes that are not a whole number of records; more points than a
    /// hierarchy entry counts, 2³¹ − 1.
    pub fn add(&mut self, _records: &[u8]) -> Result<(), Error> {
        Err(self.plan.not_built())
    }

    /// Ends the chunk.
    ///
    /// # Errors
    ///
    /// A node without a point; more bytes than a hierarchy entry holds,
    /// 2³¹ − 1.
    pub fn end(self) -> Result<EncodedNode, Error> {
        Err(self.plan.not_built())
    }
}

/// A node as the file will hold it, which can wait until those before it are
/// written. It knows what the header and the info record say of its points.
#[derive(Clone, Debug)]
pub struct EncodedNode {
    key: VoxelKey,
    points: u64,
    bytes: Vec<u8>,
}

impl EncodedNode {
    /// The key of the node.
    pub fn key(&self) -> VoxelKey {
        self.key
    }

    /// The number of points.
    pub fn points(&self) -> u64 {
        self.points
    }

    /// The memory that the node holds.
    pub fn held(&self) -> usize {
        self.bytes.capacity()
    }
}

/// Writes the nodes of a file to `W`, an empty output.
#[derive(Debug)]
pub struct CopcWriter<W> {
    plan: CopcPlan,
    out: W,
}

impl<W: Write + Seek> CopcWriter<W> {
    /// Starts a file: the header, which counts no point until
    /// [`finish`](Self::finish), and the records.
    ///
    /// # Errors
    ///
    /// Those of [`LasWriter::create`](crate::las::LasWriter::create).
    pub fn create(plan: &CopcPlan, _out: W) -> Result<Self, Error> {
        Err(plan.not_built())
    }

    /// Writes the next node. Nodes come in any order, and their
    /// chunks lie in it; their ancestors need not come.
    ///
    /// # Errors
    ///
    /// A node of another plan, or whose key was written before; the errors of the output. The
    /// file cannot be finished after an error.
    pub fn write(&mut self, _node: &EncodedNode) -> Result<(), Error> {
        Err(self.plan.not_built())
    }

    /// The memory that the index of the nodes takes.
    pub fn held(&self) -> usize {
        0
    }

    /// Writes what follows the nodes, then the header and the info record,
    /// and gives the output back, flushed. A file without a node has a root
    /// of no points (IO-69). `points` is the number of points the caller
    /// meant to write, as in [`LasWriter::finish`](crate::las::LasWriter::finish).
    ///
    /// # Errors
    ///
    /// Another number of points than `points`; an octree without a finite,
    /// positive size and spacing; a node with a point, as stored, outside the
    /// cube of its key, sides included (D161); the errors of the output and of the source of extended records.
    pub fn finish(self, _octree: &Octree, _points: u64) -> Result<(W, Written), Error> {
        drop(self.out);
        Err(self.plan.not_built())
    }
}
