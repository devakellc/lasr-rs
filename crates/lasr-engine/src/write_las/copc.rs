//! COPC files (IO-54, IO-63 to IO-69): the points that a file of the run or of a
//! chunk receives wait here until all have come, and are then sampled into the
//! nodes of the octree ([`lasr_algo::octree`]), which are written as they are made.

use std::collections::VecDeque;
use std::io::BufWriter;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use lasr_algo::octree::{Input, Key, Nodes, Pass, Space, Store, Tree};
use lasr_core::PointCloud;
use lasr_core::attribute::Scaling;
use lasr_io::copc::{CopcPlan, CopcWriter, EncodedNode, NodeEncoder, Octree, VoxelKey};
use lasr_io::las::Written;

use super::WriteError;
use super::write::{self, BUFFER};
use crate::output::{OutputFile, OutputFiles, OutputPath, ScratchFile};
use crate::pipeline::CopcOptions;
use crate::printable;
use crate::runner::{Error, Extent, Free, Pool};

/// The bytes of records that go to the scratch file, or come from it, at once.
const BLOCK: usize = 64 << 10;
/// The least memory for the points that wait, and for sampling them.
const LEAST_MEMORY: u64 = 16 << 20;
/// The depths that the first pass over the points samples.
const DEPTHS: u32 = 3;

/// What a COPC file is, beside what its [`CopcPlan`] says.
#[derive(Clone, Debug)]
pub(super) struct CopcFile {
    pub(super) plan: CopcPlan,
    pub(super) options: CopcOptions,
    pub(super) coordinates: [Scaling; 3],
    /// The points that it will have when no stage changes or removes any.
    pub(super) expected: Option<Expected>,
}

/// The points that the headers of the sources count, and their box.
#[derive(Clone, Copy, Debug)]
pub(super) struct Expected {
    pub(super) points: u64,
    pub(super) bounds: [f64; 6],
}

impl Expected {
    /// The points of two sources.
    pub(super) fn and(self, other: Self) -> Self {
        let bounds = std::array::from_fn(|i| match i {
            0..3 => self.bounds[i].min(other.bounds[i]),
            _ => self.bounds[i].max(other.bounds[i]),
        });
        Self {
            points: self.points.saturating_add(other.points),
            bounds,
        }
    }
}

/// The memory of one COPC file (IO-66), in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopcMemory {
    /// For the points that wait. More of them go to the scratch file.
    pub waiting: u64,
    /// For the subtrees that are sampled together once all points have come.
    pub sampling: u64,
}

impl Default for CopcMemory {
    fn default() -> Self {
        Self {
            waiting: 64 << 20,
            sampling: 128 << 20,
        }
    }
}

impl CopcMemory {
    /// What a file takes of a run with this budget: the one file of the run, or
    /// that of a chunk, of which several are written at once.
    pub fn of(budget: u64, is_merged: bool) -> Self {
        let part = if is_merged { 8 } else { 32 };
        Self {
            waiting: (budget / part).max(LEAST_MEMORY),
            sampling: (budget / part * 3).max(LEAST_MEMORY),
        }
    }
}

impl CopcFile {
    /// The octree for this many points in this box.
    fn tree(&self, points: u64, bounds: [f64; 6]) -> Tree {
        let asked = self.options.bbox.unwrap_or(bounds);
        // The points lie in `bbox` but for the rounding of their coordinates.
        let around = [asked, bounds].map(|bounds| Expected { points: 0, bounds });
        let around = around[0].and(around[1]).bounds;
        let space = Space::around(around, self.coordinates);
        let record = usize::from(self.plan.las().record_length());
        Tree::new(space, asked, points, record, &self.options.octree)
    }

    /// The tree of the points that the headers let expect.
    fn guess(&self) -> Option<Tree> {
        let expected = self.expected?;
        let bounds = self.stored(expected.bounds)?;
        Some(self.tree(expected.points, bounds))
    }

    /// A box with its edges rounded as the coordinates of the file are: that of the
    /// points themselves, where a header gives it with fewer digits.
    fn stored(&self, bounds: [f64; 6]) -> Option<[f64; 6]> {
        let mut stored = [0.0; 6];
        for (i, at) in bounds.into_iter().enumerate() {
            let scaling = self.coordinates[i % 3];
            let steps = ((at - scaling.offset()) / scaling.scale()).round();
            if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&steps) {
                return None;
            }
            stored[i] = scaling.coordinate(steps as i32);
        }
        Some(stored)
    }

    /// What the file takes while its points come: those that wait, the depths that are
    /// sampled first and the blocks that fill; and what sampling the rest takes beside
    /// that, once they have come. `most` is the most points it may have, if that is
    /// known.
    pub(super) fn memory(&self, share: CopcMemory, most: Option<u64>) -> (u64, u64) {
        let record = u64::from(self.plan.las().record_length());
        let all = most.map_or(u64::MAX, |most| {
            let sampling = Tree::sampling_memory(most);
            most.saturating_mul(record).saturating_add(sampling)
        });
        if all <= share.waiting.min(share.sampling) {
            // No pass is needed.
            return (all, all);
        }
        let (tree, bounds) = match (self.guess(), self.expected) {
            (Some(tree), Some(expected)) => (tree, expected.bounds),
            _ => {
                // A box about which nothing is known may fill its cube.
                let bounds = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
                (self.tree(u64::MAX, bounds), bounds)
            }
        };
        let filling = 8u64.pow(DEPTHS) * BLOCK as u64;
        let coming = (share.waiting)
            .saturating_add(Pass::memory(&tree, DEPTHS, bounds))
            .saturating_add(filling);
        (coming, share.sampling)
    }

    /// What encoding nodes takes on so many threads: for each the records of a node
    /// and what compresses them, and the nodes that wait for those before them.
    pub(super) fn encoding_memory(&self, threads: u64) -> u64 {
        let most = self.options.octree.max_points.min(1 << 20);
        let records = u64::from(most) * u64::from(self.plan.las().record_length());
        let node = self.plan.encoding_memory(most as usize);
        threads.saturating_mul(node.saturating_add(records.saturating_mul(2)))
    }
}

/// Points as the file will hold them, in the order in which they came.
#[derive(Debug)]
pub(super) struct Records {
    pub(super) bytes: Vec<u8>,
    points: u64,
    extent: Extents,
}

/// The smallest and largest stored X, Y and Z, `None` for no point.
type Extents = Option<([i32; 3], [i32; 3])>;

fn join(a: Extents, b: Extents) -> Extents {
    match (a, b) {
        (Some((low, high)), Some((more_low, more_high))) => Some((
            std::array::from_fn(|i| low[i].min(more_low[i])),
            std::array::from_fn(|i| high[i].max(more_high[i])),
        )),
        (a, b) => a.or(b),
    }
}

impl Records {
    /// The records `bytes` of all points of a cloud.
    pub(super) fn of(cloud: &PointCloud, bytes: Vec<u8>) -> Self {
        let axes = [cloud.x(), cloud.y(), cloud.z()];
        let least = axes.map(|axis| axis.iter().min().copied());
        let most = axes.map(|axis| axis.iter().max().copied());
        let extent = match (least, most) {
            ([Some(a), Some(b), Some(c)], [Some(d), Some(e), Some(f)]) => {
                Some(([a, b, c], [d, e, f]))
            }
            _ => None,
        };
        Self {
            bytes,
            points: cloud.len() as u64,
            extent,
        }
    }

    pub(super) fn points(&self) -> u64 {
        self.points
    }
}

/// A COPC file while its points come.
#[derive(Debug)]
pub(super) struct Copc {
    file: CopcFile,
    out: CopcWriter<BufWriter<OutputFile>>,
    path: OutputPath,
    input: Input<Blocks>,
    points: u64,
    extent: Extents,
    sampling: u64,
    /// The points of the chunk that comes, apart until it is complete: only in a
    /// run that goes on after one that failed (EN-44).
    of_chunk: Option<(List, u64, Extents)>,
}

impl Copc {
    /// Creates the file, under a temporary name, and the scratch file beside it.
    pub(super) fn create(
        file: &CopcFile,
        path: &OutputPath,
        files: &OutputFiles,
        memory: CopcMemory,
        keep_going: bool,
    ) -> Result<Self, Error> {
        let out = files.create(path).map_err(write::of_run)?;
        let scratch = files.scratch(path).map_err(write::of_run)?;
        let record = usize::from(file.plan.las().record_length());
        let blocks = Blocks::new(scratch, record, memory.waiting);
        Ok(Self {
            out: CopcWriter::create(&file.plan, BufWriter::with_capacity(BUFFER, out))?,
            path: path.clone(),
            input: Input::new(blocks, record, memory.waiting, file.guess()),
            points: 0,
            extent: None,
            sampling: memory.sampling,
            of_chunk: keep_going.then(Default::default),
            file: file.clone(),
        })
    }

    /// Takes the next points.
    pub(super) fn add(&mut self, records: &Records) -> Result<(), Error> {
        match &mut self.of_chunk {
            Some((list, points, extent)) => {
                *points += records.points;
                *extent = join(*extent, records.extent);
                self.input.store().put(list, &records.bytes)
            }
            None => {
                self.points += records.points;
                self.extent = join(self.extent, records.extent);
                self.input.add(&records.bytes)
            }
        }
    }

    /// Ends the points of a chunk, which are left out when it failed.
    pub(super) fn end_chunk(&mut self, complete: bool) -> Result<(), Error> {
        let Some(of_chunk) = &mut self.of_chunk else {
            return Ok(());
        };
        let (list, points, extent) = std::mem::take(of_chunk);
        if !complete {
            self.input.store().forget(list);
            return Ok(());
        }
        self.points += points;
        self.extent = join(self.extent, extent);
        self.input.append(list)
    }

    /// Samples the points and writes the file. Not on the pool, which does the
    /// work.
    pub(super) fn finish(
        mut self,
        points: u64,
        pool: &Pool,
        check: &dyn Fn() -> Result<(), Error>,
    ) -> Result<(OutputFile, Written), Error> {
        let bounds = self.bounds();
        self.check_box(bounds)?;
        let tree = self.file.tree(self.points, bounds);
        let mut nodes = File {
            plan: &self.file.plan,
            out: &mut self.out,
        };
        self.input
            .finish(&tree, self.sampling, pool.own(), &mut nodes, check)?;
        let octree = Octree {
            center: tree.space().center(),
            halfsize: tree.space().halfsize(),
            spacing: tree.spacing(),
        };
        let (out, written) = self.out.finish(&octree, points)?;
        write::ready(out, &self.path, written)
    }

    /// The box of the points that came.
    fn bounds(&self) -> [f64; 6] {
        let mut bounds = [0.0; 6];
        if let Some((low, high)) = self.extent {
            for (axis, scaling) in self.file.coordinates.into_iter().enumerate() {
                let (a, b) = (
                    scaling.coordinate(low[axis]),
                    scaling.coordinate(high[axis]),
                );
                // The other way round when the scale is negative.
                bounds[axis] = a.min(b);
                bounds[axis + 3] = a.max(b);
            }
        }
        bounds
    }

    /// That `bbox` holds every point (IO-68), up to the rounding of a coordinate.
    fn check_box(&self, bounds: [f64; 6]) -> Result<(), Error> {
        let Some(asked) = self.file.options.bbox.filter(|_| self.points > 0) else {
            return Ok(());
        };
        let holds = (0..3).all(|axis| {
            let step = self.file.coordinates[axis].scale().abs() / 2.0;
            asked[axis] - step <= bounds[axis] && bounds[axis + 3] <= asked[axis + 3] + step
        });
        if holds {
            return Ok(());
        }
        Err(Error::Stage(Box::new(WriteError::OutsideBox {
            file: printable(self.path.name()).into_owned(),
            bbox: asked,
            bounds,
        })))
    }
}

/// The nodes of a file, on their way to it.
struct File<'a> {
    plan: &'a CopcPlan,
    out: &'a mut CopcWriter<BufWriter<OutputFile>>,
}

impl Nodes<Error> for File<'_> {
    type Open = NodeEncoder;
    type Ready = EncodedNode;

    fn open(&self, key: Key) -> Result<NodeEncoder, Error> {
        Ok(self.plan.node(VoxelKey {
            depth: key.depth,
            x: key.x,
            y: key.y,
            z: key.z,
        })?)
    }

    fn add(&self, node: &mut NodeEncoder, records: &[u8]) -> Result<(), Error> {
        Ok(node.add(records)?)
    }

    fn end(&self, node: NodeEncoder) -> Result<EncodedNode, Error> {
        Ok(node.end()?)
    }

    fn write(&mut self, node: EncodedNode) -> Result<(), Error> {
        Ok(self.out.write(&node)?)
    }
}

/// Records in blocks, in memory up to a limit and then in a scratch file, whose
/// blocks are used again once they were read.
#[derive(Debug)]
struct Blocks {
    file: ScratchFile,
    /// The bytes of a full block, whole records.
    block: usize,
    most: u64,
    /// The bytes of the full blocks in memory.
    held: AtomicU64,
    free: Mutex<Free>,
}

/// Some of them.
#[derive(Debug, Default)]
struct List {
    blocks: VecDeque<Block>,
    /// The last, which is not full.
    last: Vec<u8>,
    bytes: u64,
}

#[derive(Debug)]
enum Block {
    Held(Vec<u8>),
    Written(Extent),
}

impl Blocks {
    fn new(file: ScratchFile, record: usize, most: u64) -> Self {
        Self {
            file,
            block: (BLOCK / record).max(1) * record,
            most,
            held: AtomicU64::new(0),
            free: Mutex::default(),
        }
    }

    fn free(&self) -> MutexGuard<'_, Free> {
        self.free.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts a block where there is room.
    fn keep(&self, bytes: Vec<u8>) -> Result<Block, Error> {
        let length = bytes.len() as u64;
        let held = self.held.fetch_add(length, Ordering::Relaxed);
        if held + length <= self.most {
            return Ok(Block::Held(bytes));
        }
        self.held.fetch_sub(length, Ordering::Relaxed);
        let place = self.free().take(bytes.len(), u64::MAX);
        let place = place.ok_or(Error::Misused("a scratch file is longer than any"))?;
        let written = self.file.write_all_at(&bytes, place.start());
        written.map_err(Error::Spill)?;
        Ok(Block::Written(place))
    }

    /// Drops a list.
    fn forget(&self, list: List) {
        for block in list.blocks {
            match block {
                Block::Held(bytes) => {
                    self.held.fetch_sub(bytes.len() as u64, Ordering::Relaxed);
                }
                Block::Written(place) => self.free().give_back(&place),
            }
        }
    }
}

impl Store for Blocks {
    type List = List;
    type Error = Error;

    fn put(&self, list: &mut List, mut records: &[u8]) -> Result<(), Error> {
        list.bytes += records.len() as u64;
        while !records.is_empty() {
            if list.last.capacity() == 0 {
                list.last.reserve_exact(self.block);
            }
            let room = self.block - list.last.len();
            let (now, later) = records.split_at(room.min(records.len()));
            list.last.extend_from_slice(now);
            records = later;
            if list.last.len() == self.block {
                let full = std::mem::take(&mut list.last);
                list.blocks.push_back(self.keep(full)?);
            }
        }
        Ok(())
    }

    fn append(&self, list: &mut List, more: List) -> Result<(), Error> {
        if !list.last.is_empty() {
            let last = std::mem::take(&mut list.last);
            list.blocks.push_back(self.keep(last)?);
        }
        list.blocks.extend(more.blocks);
        list.last = more.last;
        list.bytes += more.bytes;
        Ok(())
    }

    fn bytes(&self, list: &List) -> u64 {
        list.bytes
    }

    fn take(&self, list: &mut List, records: &mut Vec<u8>) -> Result<(), Error> {
        match list.blocks.pop_front() {
            Some(Block::Held(bytes)) => {
                self.held.fetch_sub(bytes.len() as u64, Ordering::Relaxed);
                *records = bytes;
            }
            Some(Block::Written(place)) => {
                records.clear();
                records.resize(place.length(), 0);
                let read = self.file.read_exact_at(records, place.start());
                read.map_err(Error::Spill)?;
                self.free().give_back(&place);
            }
            None => *records = std::mem::take(&mut list.last),
        }
        list.bytes -= records.len() as u64;
        Ok(())
    }
}
