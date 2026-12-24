//! Writing COPC files (IO-65, IO-69): the file of an octree whose nodes are
//! made elsewhere. This module is the boundary between the two.
//!
//! What gives the nodes decides which point goes to which node, merges small
//! nodes, sorts the points of a node and gives the nodes, in an order that it
//! fixes. What writes the file decides everything else: the header and the
//! records, the info record, one LAZ chunk for each node, in the order that
//! they come, the chunk table, the hierarchy with an entry of no points for
//! each ancestor that is not given, its pages, and the 32-bit limits of its
//! entries.
//!
//! 1. [`CopcPlan::new`] decides all that does not depend on the points.
//! 2. [`CopcPlan::records`] packs points of a cloud into point records of the
//!    file, uncompressed. They are what the octree routes, spills and sorts.
//! 3. [`CopcPlan::node`] compresses the records of a node to an
//!    [`EncodedNode`], on any thread, piece by piece when they are many.
//! 4. [`CopcWriter`] writes the nodes, and at the end the octree they are of
//!    ([`Octree`]), which may be known only then (IO-68).
//!
//! The bytes of the file are a function of the plan, the octree, the records
//! of its nodes and the order of the nodes, whatever the number of threads
//! and the pieces.
//!
//! The writer follows the COPC 1.0 specification (<https://copc.io>); no code
//! is taken from another.

use std::collections::BTreeMap;
use std::io::{Seek, Write};
use std::ops::Range;

use lasr_core::cloud::{GpsTimeType, PointCloud};
use lasr_core::record::Record;

use super::VoxelKey;
use super::info::{self, CopcInfo};
use super::pages::{MOST_ENTRIES, MOST_IN_FILE, Place, is_node, pages};
use crate::error::Error;
use crate::las::writer::{ChunkEncoder, EncodedChunk};
use crate::las::{LasContent, LasOptions, LasPlan, LasWriter, Written};

/// The record ID of the hierarchy.
const HIERARCHY: u16 = 1000;
/// The bytes of the header of an extended record.
const EVLR_HEADER: u64 = 60;

/// The octree of a file: its cube, and the spacing of the points of its root.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Octree {
    /// The centre of the cube. Every point lies in the cube, sides included.
    pub center: [f64; 3],
    /// Half the side of the cube, above 0.
    pub halfsize: f64,
    /// The side of the cube over the cells that the root is sampled with.
    pub spacing: f64,
}

impl Octree {
    /// The cube of a node, as [`CopcInfo::cube`] gives it to a reader. A
    /// point belongs to a node when its coordinates, made from the integers
    /// that the file stores, lie in the cube, sides included.
    pub fn cube(&self, key: VoxelKey) -> [f64; 6] {
        info::cube(self.center, self.halfsize, key)
    }

    /// Why it cannot be the octree of a file.
    fn fault(&self) -> Option<String> {
        let positive = |v: f64| v.is_finite() && v > 0.0;
        let cube = self.cube(VoxelKey::ROOT);
        let whole = positive(self.halfsize)
            && positive(self.spacing)
            && cube.iter().all(|v| v.is_finite())
            // The cube of a size that its centre rounds away.
            && (0..3).all(|a| cube[a] < cube[a + 3]);
        (!whole).then(|| {
            format!(
                "its octree has no cube, or no spacing: centre {}, {}, {}, half size {}, spacing \
                 {}",
                self.center[0], self.center[1], self.center[2], self.halfsize, self.spacing
            )
        })
    }
}

/// What a COPC file is, before its points: LAS 1.4, point format 6, 7 or 8,
/// compressed.
#[derive(Clone, Debug)]
pub struct CopcPlan(LasPlan);

impl CopcPlan {
    /// Plans a file. Of the options, a `pdrf` of 0 to 3 stands for the format
    /// of 6 to 8 with its fields (IO-69, OQ-381), and without one the format is chosen
    /// from the attributes among those three. COPC records of the source are
    /// not passed through.
    ///
    /// # Errors
    ///
    /// A `version` other than 4, a `compressed` that is not set, and what
    /// [`LasPlan::new`] refuses.
    pub fn new(options: &LasOptions, content: &LasContent<'_>) -> Result<Self, Error> {
        let info = record(info::INFO, false, "COPC info", vec![0; info::SIZE]);
        LasPlan::of_copc(options, content, info).map(Self)
    }

    /// The plan of the file as a LAZ file: its format, the bytes of a record
    /// and its warnings. A [`LasWriter`] refuses it.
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
        cloud: &PointCloud,
        points: Range<usize>,
        times: Option<GpsTimeType>,
    ) -> Result<Vec<u8>, Error> {
        self.0.pack(cloud, points, times)
    }

    /// Starts to compress the node `key`.
    ///
    /// # Errors
    ///
    /// A key that names no node: deeper than 31, or beyond the nodes of its
    /// depth. Those of the codec.
    pub fn node(&self, key: VoxelKey) -> Result<NodeEncoder, Error> {
        if !is_node(key) {
            return Err(self.0.failed(format!("{key} names no node of an octree")));
        }
        let chunk = self.0.chunk()?;
        Ok(NodeEncoder { key, chunk })
    }

    /// The most memory that a [`NodeEncoder`] of `points` points takes until
    /// its end, beside the records that it is given (EN-23).
    pub fn encoding_memory(&self, points: usize) -> u64 {
        self.0.chunk_memory(points)
    }
}

/// A record of COPC.
fn record(id: u16, extended: bool, description: &str, payload: Vec<u8>) -> Record {
    let mut record = Record::new(info::USER, id, extended, payload);
    // Shorter than the field.
    record.description[..description.len()].copy_from_slice(description.as_bytes());
    record
}

/// Compresses the points of one node into one chunk. It holds the compressed
/// bytes and the models of the codec, not the records.
#[derive(Debug)]
pub struct NodeEncoder {
    key: VoxelKey,
    chunk: ChunkEncoder,
}

impl NodeEncoder {
    /// Adds the next records, whole ones, in the order of the file.
    ///
    /// # Errors
    ///
    /// Bytes that are not a whole number of records; more points than a
    /// hierarchy entry counts, 2³¹ − 1.
    pub fn add(&mut self, records: &[u8]) -> Result<(), Error> {
        self.chunk.add(records)
    }

    /// Ends the chunk.
    ///
    /// # Errors
    ///
    /// A node without a point; more bytes than a hierarchy entry holds,
    /// 2³¹ − 1.
    pub fn end(self) -> Result<EncodedNode, Error> {
        Ok(EncodedNode {
            key: self.key,
            chunk: self.chunk.end()?,
        })
    }
}

/// A node as the file will hold it, which can wait until those before it are
/// written. It knows what the header and the info record say of its points.
#[derive(Clone, Debug)]
pub struct EncodedNode {
    key: VoxelKey,
    chunk: EncodedChunk,
}

impl EncodedNode {
    /// The key of the node.
    pub fn key(&self) -> VoxelKey {
        self.key
    }

    /// The number of points.
    pub fn points(&self) -> u64 {
        self.chunk.points()
    }

    /// The memory that the node holds.
    pub fn held(&self) -> usize {
        self.chunk.held()
    }
}

/// A node that was written.
#[derive(Clone, Copy, Debug)]
struct WrittenNode {
    place: Place,
    /// The smallest and largest stored X, Y and Z.
    extent: [(i32, i32); 3],
}

/// Writes the nodes of a file to `W`, an empty output. Until
/// [`finish`](Self::finish) the header counts no point and the info record is
/// empty.
#[derive(Debug)]
pub struct CopcWriter<W> {
    plan: CopcPlan,
    out: LasWriter<W>,
    nodes: BTreeMap<VoxelKey, WrittenNode>,
    /// The smallest and largest GPS time that is not 0.
    gps_time: Option<(f64, f64)>,
}

impl<W: Write + Seek> CopcWriter<W> {
    /// Starts a file: the header, which counts no point until
    /// [`finish`](Self::finish), and the records.
    ///
    /// # Errors
    ///
    /// An output that already holds bytes; the errors of `out`.
    pub fn create(plan: &CopcPlan, out: W) -> Result<Self, Error> {
        Ok(Self {
            plan: plan.clone(),
            out: LasWriter::create_copc(&plan.0, out)?,
            nodes: BTreeMap::new(),
            gps_time: None,
        })
    }

    /// Writes the next node. Nodes come in any order, which is that of their
    /// chunks in the file: the caller fixes it, so that the same points give
    /// the same bytes. Their ancestors need not come.
    ///
    /// # Errors
    ///
    /// A node of another plan, one that was written before, or one more than
    /// a hierarchy that lasr-rs reads has entries (D87); the errors of the
    /// output. The file cannot be finished after an error.
    pub fn write(&mut self, node: &EncodedNode) -> Result<(), Error> {
        self.put(node).inspect_err(|_| self.out.fail())
    }

    fn put(&mut self, node: &EncodedNode) -> Result<(), Error> {
        if self.nodes.contains_key(&node.key) {
            return Err(self
                .plan
                .0
                .failed(format!("the node {} was given twice", node.key)));
        }
        if self.nodes.len() == MOST_IN_FILE {
            return Err(self.too_many(MOST_IN_FILE + 1));
        }
        let bytes = self.out.append(&node.chunk)?;
        if let Some((low, high)) = node.chunk.gps_time {
            let range = self.gps_time.get_or_insert((low, high));
            *range = (range.0.min(low), range.1.max(high));
        }
        let place = Place {
            start: bytes.start,
            // Both at most 2³¹ − 1, which the encoder checks.
            size: (bytes.end - bytes.start) as u32,
            points: node.points() as u32,
        };
        let extent = node.chunk.extent;
        self.nodes.insert(node.key, WrittenNode { place, extent });
        Ok(())
    }

    fn too_many(&self, entries: usize) -> Error {
        self.plan.0.failed(format!(
            "the hierarchy of its octree would have {entries} entries or more, and lasr-rs reads \
             at most {MOST_IN_FILE}: allow a smaller depth, or more points in a chunk"
        ))
    }

    /// The memory that the list of the nodes written takes, about.
    pub fn held(&self) -> usize {
        // A map of this kind fills its leaves half at the least.
        2 * self.nodes.len() * size_of::<(VoxelKey, WrittenNode)>() + self.out.held()
    }

    /// Writes what follows the nodes, then the header and the info record,
    /// and gives the output back, flushed. A file without a node has a root
    /// of no points (IO-69). `points` is the number of points the caller
    /// meant to write, as in [`LasWriter::finish`].
    ///
    /// # Errors
    ///
    /// Another number of points than `points`; an octree without a finite,
    /// positive size and spacing; a node one of whose points, as stored, lies
    /// outside its [cube](Octree::cube), but for the rounding of `f64`, for
    /// which a reader would end its run (D161); more nodes, with their
    /// ancestors, than lasr-rs reads; the errors of the output and of the
    /// source of extended records.
    pub fn finish(mut self, octree: &Octree, points: u64) -> Result<(W, Written), Error> {
        let las = self.plan.0.clone();
        if let Some(reason) = octree.fault() {
            return Err(las.failed(reason));
        }
        self.check_places(octree)?;
        self.out.end_points(points)?;
        let nodes = std::mem::take(&mut self.nodes);
        let at = self.out.position() + EVLR_HEADER;
        let nodes = nodes.into_iter().map(|(key, n)| (key, n.place)).collect();
        let made = pages(nodes, at, MOST_ENTRIES, MOST_IN_FILE)
            .map_err(|entries| self.too_many(entries))?;
        let (low, high) = self.gps_time.unwrap_or_default();
        let info = CopcInfo::made(octree, at..at + made.root, [low, high]);
        self.out.fill_first_record(&info.payload())?;
        let hierarchy = record(HIERARCHY, true, "COPC hierarchy", made.bytes);
        // The first of the extended records: a reader that does not read
        // them all reads it.
        self.out.end(Some(&hierarchy))
    }

    /// That the points of each node lie in its cube.
    fn check_places(&self, octree: &Octree) -> Result<(), Error> {
        let las = &self.plan.0;
        for (key, node) in &self.nodes {
            let (cube, held) = (octree.cube(*key), las.bounds_of(&node.extent));
            for axis in 0..3 {
                let slack = info::rounding(octree.center[axis], octree.halfsize);
                let within =
                    held[axis] >= cube[axis] - slack && held[axis + 3] <= cube[axis + 3] + slack;
                if !within {
                    return Err(las.failed(format!(
                        "the points of the node {key} of its octree have {} from {} to {}, \
                         outside the cube of the node, {} to {}",
                        ["X", "Y", "Z"][axis],
                        held[axis],
                        held[axis + 3],
                        cube[axis],
                        cube[axis + 3]
                    )));
                }
            }
        }
        Ok(())
    }
}
