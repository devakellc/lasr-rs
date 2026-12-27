//! COPC files (IO-54, IO-63 to IO-69): the points that a file of the run or of a
//! chunk receives wait here until all have come, and are then sampled into the
//! nodes of the octree ([`lasrust_algo::octree`]), which are written as they are made.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufWriter};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};

use lasrust_algo::octree::{Check, Input, Key, LEAST, Nodes, Pass, Sampling, Space, Store, Tree};
use lasrust_core::PointCloud;
use lasrust_core::attribute::Scaling;
use lasrust_io::copc::{CopcPlan, CopcWriter, EncodedNode, NodeEncoder, Octree, VoxelKey};
use lasrust_io::las::Written;

use super::WriteError;
use super::write::{self, BUFFER};
use crate::output::{OutputFile, OutputFiles, OutputPath, ScratchFile};
use crate::pipeline::CopcOptions;
use crate::platform;
use crate::printable;
use crate::runner::{Error, Extent, Free, Pool};

/// The bytes of records that go to the scratch file, or come from it, at once.
const BLOCK: usize = 64 << 10;
/// The least memory for the points that wait, and for sampling them.
pub(super) const LEAST_MEMORY: u64 = 16 << 20;
/// The depths that the first pass over the points samples.
const DEPTHS: u32 = 3;
/// The blocks that fill while a pass goes on, one for each octant below it, and those
/// that wait for the disk.
const FILLING: u64 = 8u64.pow(DEPTHS) * BLOCK as u64 + BESIDE;
/// The bytes that may wait for the thread that writes the scratch file, beside what the
/// jobs give that run then.
const BESIDE: u64 = 8 << 20;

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
    /// The points that wait, in bytes, when the first pass over them begins, at most
    /// `waiting`. The jobs that make the records share the pass, so that early is
    /// quick; but it takes more memory than a small file does without one.
    pub begins: u64,
    /// For the subtrees that are sampled together once all points have come.
    pub sampling: u64,
    /// For the whole process then, beside what it had when the file was created: the
    /// budget of the run. When little of it is left, `sampling` is less.
    pub all: u64,
}

impl Default for CopcMemory {
    fn default() -> Self {
        Self {
            waiting: 64 << 20,
            begins: 64 << 20,
            sampling: 128 << 20,
            all: u64::MAX,
        }
    }
}

impl CopcMemory {
    /// What a file takes of a run with this budget: the one file of the run, or
    /// that of a chunk, of which several are written at once.
    pub fn of(budget: u64, is_merged: bool) -> Self {
        let part = if is_merged { 8 } else { 32 };
        let waiting = (budget / part).max(LEAST_MEMORY);
        Self {
            waiting,
            begins: if is_merged { LEAST_MEMORY } else { waiting },
            sampling: (budget / part * 3).max(LEAST_MEMORY),
            // The runner counts the files of the chunks that run at once.
            all: if is_merged { budget } else { u64::MAX },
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
        if self.is_small(share, most) {
            let all = self.whole(most);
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
        let coming = (share.waiting)
            .saturating_add(Pass::memory(&tree, DEPTHS, bounds))
            .saturating_add(FILLING);
        (coming, share.sampling)
    }

    /// What this many points and sampling them take, all in memory.
    pub(super) fn whole(&self, points: Option<u64>) -> u64 {
        let record = u64::from(self.plan.las().record_length());
        points.map_or(u64::MAX, |points| {
            let sampling = Tree::sampling_memory(points);
            points.saturating_mul(record).saturating_add(sampling)
        })
    }

    /// Whether a file of at most so many points needs no pass over them.
    pub(super) fn is_small(&self, share: CopcMemory, most: Option<u64>) -> bool {
        self.whole(most) <= share.begins.min(share.waiting).min(share.sampling)
    }

    /// [`encoding_memory`](Self::encoding_memory) for the most points that are
    /// expected, if that is known.
    pub(super) fn encoding(&self, threads: u64, most: Option<u64>) -> u64 {
        self.encoding_memory(threads, most.unwrap_or(u64::MAX))
    }

    /// What a file takes for each point while it is one of few, all in memory: twice
    /// what it has and what samples it, as [`memory`](Self::memory) counts them.
    pub(super) fn point_memory(&self) -> u64 {
        2 * (u64::from(self.plan.las().record_length()) + Tree::sampling_memory(1))
    }

    /// What a job takes for each point that it gives to the first pass: the record and
    /// what [`Pass`] needs to follow it.
    pub(super) fn pass_memory(&self) -> u64 {
        u64::from(self.plan.las().record_length()) + Pass::POINT
    }

    /// What encoding nodes takes on so many threads: for each the records of a node
    /// and what compresses them, and the nodes that wait for those before them. A
    /// file of few points has neither full nodes nor one for each thread.
    pub(super) fn encoding_memory(&self, threads: u64, points: u64) -> u64 {
        let threads = threads.min(points.div_ceil(LEAST as u64));
        let most = u64::from(self.options.octree.max_points.min(1 << 20)).min(points);
        let records = most * u64::from(self.plan.las().record_length());
        let node = self.plan.encoding_memory(most as usize);
        threads.saturating_mul(node.saturating_add(records.saturating_mul(2)))
    }
}

/// Points that were given to a file ([`Points::take`]).
#[derive(Debug)]
pub(super) struct Records {
    points: u64,
    extent: Extents,
    /// They themselves, when the file is not to have them before their chunk is
    /// complete.
    apart: Option<Apart>,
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
    pub(super) fn points(&self) -> u64 {
        self.points
    }
}

/// Where the points of a file wait: apart from the file itself, so that the threads of
/// the pool give them while others say which chunks are complete.
#[derive(Debug)]
pub(super) struct Points {
    input: Input<Blocks>,
    /// Whether the points of a chunk wait apart until it is complete: only in a run
    /// that goes on after one that failed (EN-44).
    by_chunk: bool,
}

/// Points of a chunk that wait apart. Dropped, they are gone.
#[derive(Debug)]
struct Apart {
    list: List,
    of: Arc<Points>,
}

impl Drop for Apart {
    fn drop(&mut self) {
        self.of.input.store().forget(std::mem::take(&mut self.list));
    }
}

impl Points {
    /// Takes all points of a cloud, whose records these are. For the pool: this waits
    /// for no disk, but whoever has the result calls [`settle`](Self::settle).
    pub(super) fn take(
        self: &Arc<Self>,
        cloud: &PointCloud,
        mut records: Vec<u8>,
    ) -> Result<Records, Error> {
        let axes = [cloud.x(), cloud.y(), cloud.z()];
        let least = axes.map(|axis| axis.iter().min().copied());
        let most = axes.map(|axis| axis.iter().max().copied());
        let extent = match (least, most) {
            ([Some(a), Some(b), Some(c)], [Some(d), Some(e), Some(f)]) => {
                Some(([a, b, c], [d, e, f]))
            }
            _ => None,
        };
        let mut apart = None;
        if self.by_chunk {
            let apart = apart.insert(Apart {
                list: List::default(),
                of: Arc::clone(self),
            });
            self.input.store().put(&mut apart.list, &records)?;
        } else {
            self.input.add(&mut records)?;
        }
        Ok(Records {
            points: cloud.len() as u64,
            extent,
            apart,
        })
    }

    /// Waits until no more waits for the disk than may. Not for a thread of the pool
    /// (EN-19).
    pub(super) fn settle(&self) -> Result<(), Error> {
        self.input.store().settle()
    }
}

/// A COPC file while its points come.
#[derive(Debug)]
pub(super) struct Copc {
    file: CopcFile,
    out: CopcWriter<BufWriter<OutputFile>>,
    path: OutputPath,
    input: Arc<Points>,
    points: u64,
    extent: Extents,
    memory: CopcMemory,
    /// What the process held when the file was created.
    before: u64,
    /// Of the chunk that comes, when its points wait apart.
    of_chunk: (Option<Apart>, u64, Extents),
}

/// What there is to say of a file that was made.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Told {
    /// The bytes by which its memory was too little.
    pub(super) over: u64,
    pub(super) crowded: Option<Crowded>,
}

/// The nodes of more points than are asked for, which only those of the deepest level
/// can have: no level is below them that would take some.
#[derive(Clone, Copy, Debug)]
pub(super) struct Crowded {
    pub(super) nodes: u64,
    /// The points of the largest.
    pub(super) largest: u64,
    /// The most that are asked for.
    pub(super) most: u64,
    pub(super) deepest: u32,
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
            input: Arc::new(Points {
                input: Input::new(
                    blocks,
                    record,
                    memory.begins.min(memory.waiting),
                    file.guess(),
                ),
                by_chunk: keep_going,
            }),
            points: 0,
            extent: None,
            memory,
            before: resident().unwrap_or(0),
            of_chunk: Default::default(),
            file: file.clone(),
        })
    }

    /// What takes the points.
    pub(super) fn points(&self) -> &Arc<Points> {
        &self.input
    }

    /// Notes points that [`points`](Self::points) took.
    pub(super) fn add(&mut self, records: Records) -> Result<(), Error> {
        let Some(mut apart) = records.apart else {
            self.points += records.points;
            self.extent = join(self.extent, records.extent);
            return Ok(());
        };
        let (all, points, extent) = &mut self.of_chunk;
        *points += records.points;
        *extent = join(*extent, records.extent);
        match all {
            Some(all) => {
                let list = std::mem::take(&mut apart.list);
                self.input.input.store().append(&mut all.list, list)
            }
            None => {
                *all = Some(apart);
                Ok(())
            }
        }
    }

    /// Ends the points of a chunk. Those that waited apart are left out when it
    /// failed.
    pub(super) fn end_chunk(&mut self, complete: bool) -> Result<(), Error> {
        let (apart, points, extent) = std::mem::take(&mut self.of_chunk);
        let Some(mut apart) = apart.filter(|_| complete) else {
            return Ok(());
        };
        self.points += points;
        self.extent = join(self.extent, extent);
        self.input.input.append(std::mem::take(&mut apart.list))
    }

    /// Samples the points and writes the file. Not on the pool, which does the
    /// work.
    pub(super) fn finish(
        mut self,
        points: u64,
        pool: &Pool,
        check: &Check<'_, Error>,
    ) -> Result<(OutputFile, Written, Told), Error> {
        let bounds = self.bounds();
        self.check_box(bounds)?;
        let tree = self.file.tree(self.points, bounds);
        let (memory, beyond) = self.sampling(&tree, bounds, pool.threads().get() as u64);
        // Every chunk has ended, and with it what gave points.
        let input = Arc::into_inner(self.input);
        let input = input.ok_or(Error::Misused("points come to a file that ends"))?;
        let nodes = File {
            plan: &self.file.plan,
            out: Mutex::new(&mut self.out),
            most: tree.most() as u64,
            crowded: AtomicU64::new(0),
            largest: AtomicU64::new(0),
        };
        let over = (input.input).finish(&tree, memory, pool.own(), &nodes, check)?;
        let over = over.saturating_add(beyond);
        let crowded = nodes.crowded(tree.deepest());
        let octree = Octree {
            center: tree.space().center(),
            halfsize: tree.space().halfsize(),
            spacing: tree.spacing(),
        };
        let (out, written) = self.out.finish(&octree, points)?;
        let (out, written) = write::ready(out, &self.path, written)?;
        Ok((out, written, Told { over, crowded }))
    }

    /// What there is for the passes and for sampling on so many threads: what the
    /// process leaves of the budget, and encoding the nodes. The process holds more
    /// than its parts say, since what the chunks gave back does not all go to the
    /// system. Beside it, by how much what is there and the encoding alone are more
    /// than the budget.
    fn sampling(&self, tree: &Tree, bounds: [f64; 6], threads: u64) -> (Sampling, u64) {
        // Beside the first pass, which is one of those that `all` is for.
        let beside = match resident() {
            Some(now) => (now.saturating_sub(self.before)).saturating_sub(self.input.input.held()),
            None => (self.input.input.store().held.load(Ordering::Relaxed)).saturating_add(FILLING),
        };
        let beside = beside.saturating_add(self.file.encoding_memory(threads, self.points));
        let first = Pass::memory(tree, DEPTHS, bounds);
        let asked = self.memory.sampling.saturating_add(first);
        let sampling = Sampling {
            all: asked.min(self.memory.all.saturating_sub(beside)),
            least: self.memory.sampling.min(LEAST_MEMORY),
        };
        (sampling, beside.saturating_sub(self.memory.all))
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

/// What the process holds in memory now, if the system tells.
fn resident() -> Option<u64> {
    platform::process_memory().map(|memory| memory.resident)
}

/// The nodes of a file, on their way to it.
struct File<'a> {
    plan: &'a CopcPlan,
    out: Mutex<&'a mut CopcWriter<BufWriter<OutputFile>>>,
    /// The most points that a node is to have.
    most: u64,
    /// The nodes that have more, and the points of the largest.
    crowded: AtomicU64,
    largest: AtomicU64,
}

impl File<'_> {
    fn crowded(&self, deepest: u32) -> Option<Crowded> {
        let nodes = self.crowded.load(Ordering::Relaxed);
        (nodes > 0).then(|| Crowded {
            nodes,
            largest: self.largest.load(Ordering::Relaxed),
            most: self.most,
            deepest,
        })
    }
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
        let node = node.end()?;
        if node.points() > self.most {
            self.crowded.fetch_add(1, Ordering::Relaxed);
            self.largest.fetch_max(node.points(), Ordering::Relaxed);
        }
        Ok(node)
    }

    fn held(&self, node: &EncodedNode) -> u64 {
        // Its layers, and the chunk that was made of them.
        2 * node.held() as u64
    }

    fn write(&self, node: EncodedNode) -> Result<(), Error> {
        Ok(lock(&self.out).write(&node)?)
    }
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic ends the run, or the chunk that has it.
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Records in blocks, in memory up to a limit and then in a scratch file, whose
/// blocks are used again once they were read. The file is written beside, by a thread
/// that begins with the first block for it.
#[derive(Debug)]
struct Blocks {
    disk: Arc<Disk>,
    writer: OnceLock<Option<JoinHandle<()>>>,
    /// The bytes of a full block, whole records.
    block: usize,
    most: u64,
    /// The bytes of the blocks in memory.
    held: AtomicU64,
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
    /// In the scratch file, or on the way to it.
    Written(Extent),
}

/// The scratch file, and the blocks on their way to it.
#[derive(Debug)]
struct Disk {
    file: ScratchFile,
    queue: Mutex<Queue>,
    /// A block came or was written, or the file ends.
    changed: Condvar,
}

#[derive(Debug, Default)]
struct Queue {
    free: Free,
    /// Blocks by their places.
    waiting: BTreeMap<u64, Vec<u8>>,
    /// The places of those that are written now, with that of one that nobody needs
    /// any more.
    writing: BTreeMap<u64, Option<Extent>>,
    /// The bytes of both.
    bytes: u64,
    /// Why a block could not be written.
    failed: Option<(io::ErrorKind, String)>,
    ended: bool,
}

impl Queue {
    fn check(&self) -> Result<(), Error> {
        match &self.failed {
            None => Ok(()),
            Some((kind, text)) => Err(Error::Spill(io::Error::new(*kind, text.clone()))),
        }
    }

    /// Takes the next block to write, with its place, which nobody reads or uses again
    /// until it [is written](Self::wrote).
    fn next(&mut self) -> Option<(u64, Vec<u8>)> {
        let (at, bytes) = self.waiting.pop_first()?;
        self.writing.insert(at, None);
        Some((at, bytes))
    }

    /// Notes that a block of [`next`](Self::next) was written, or why not.
    fn wrote(&mut self, at: u64, length: usize, written: io::Result<()>) {
        self.bytes -= length as u64;
        if let Some(place) = self.writing.remove(&at).flatten() {
            self.free.give_back(&place);
        }
        if let Err(error) = written {
            let failed = (error.kind(), error.to_string());
            self.failed.get_or_insert(failed);
        }
    }
}

impl Disk {
    fn wait<'a>(&self, queue: MutexGuard<'a, Queue>) -> MutexGuard<'a, Queue> {
        let queue = self.changed.wait(queue);
        queue.unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes the next block, if there is one. The queue is not locked meanwhile.
    fn write<'a>(&'a self, mut queue: MutexGuard<'a, Queue>) -> MutexGuard<'a, Queue> {
        let Some((at, bytes)) = queue.next() else {
            return queue;
        };
        drop(queue);
        let written = self.file.write_all_at(&bytes, at);
        let mut queue = lock(&self.queue);
        queue.wrote(at, bytes.len(), written);
        self.changed.notify_all();
        queue
    }

    /// Writes the blocks that come, until the file ends or one cannot be written.
    fn write_all(&self) {
        let mut queue = lock(&self.queue);
        while !queue.ended && queue.failed.is_none() {
            queue = if queue.waiting.is_empty() {
                self.wait(queue)
            } else {
                self.write(queue)
            };
        }
    }
}

impl Drop for Blocks {
    fn drop(&mut self) {
        lock(&self.disk.queue).ended = true;
        self.disk.changed.notify_all();
        if let Some(writer) = self.writer.take().flatten() {
            // It does not panic, and the run ends if it did.
            let _ = writer.join();
        }
    }
}

impl Blocks {
    fn new(file: ScratchFile, record: usize, most: u64) -> Self {
        Self {
            disk: Arc::new(Disk {
                file,
                queue: Mutex::default(),
                changed: Condvar::new(),
            }),
            writer: OnceLock::new(),
            block: (BLOCK / record).max(1) * record,
            most,
            held: AtomicU64::new(0),
        }
    }

    /// Puts a block where there is room.
    fn keep(&self, bytes: Vec<u8>) -> Result<Block, Error> {
        let length = bytes.len() as u64;
        let held = self.held.fetch_add(length, Ordering::Relaxed);
        if held + length <= self.most {
            return Ok(Block::Held(bytes));
        }
        self.held.fetch_sub(length, Ordering::Relaxed);
        let mut queue = lock(&self.disk.queue);
        queue.check()?;
        let place = queue.free.take(bytes.len(), u64::MAX);
        let place = place.ok_or(Error::Misused("a scratch file is longer than any"))?;
        queue.bytes += length;
        queue.waiting.insert(place.start(), bytes);
        drop(queue);
        self.disk.changed.notify_all();
        self.writer.get_or_init(|| {
            let disk = Arc::clone(&self.disk);
            let thread = thread::Builder::new().name("lasrust-scratch".into());
            // Without it `settle` writes.
            thread.spawn(move || disk.write_all()).ok()
        });
        Ok(Block::Written(place))
    }

    /// Drops a list, and waits for nothing.
    fn forget(&self, list: List) {
        for block in list.blocks {
            match block {
                Block::Held(bytes) => {
                    self.held.fetch_sub(bytes.len() as u64, Ordering::Relaxed);
                }
                Block::Written(place) => {
                    let mut queue = lock(&self.disk.queue);
                    if let Some(dropped) = queue.writing.get_mut(&place.start()) {
                        *dropped = Some(place);
                        continue;
                    }
                    if let Some(bytes) = queue.waiting.remove(&place.start()) {
                        queue.bytes -= bytes.len() as u64;
                    }
                    queue.free.give_back(&place);
                }
            }
        }
    }

    /// Reads a block, from the queue when it was not written yet.
    fn read(&self, place: &Extent, records: &mut Vec<u8>) -> Result<(), Error> {
        let mut queue = lock(&self.disk.queue);
        while queue.writing.contains_key(&place.start()) {
            queue = self.disk.wait(queue);
        }
        queue.check()?;
        if let Some(bytes) = queue.waiting.remove(&place.start()) {
            queue.bytes -= bytes.len() as u64;
            *records = bytes;
        } else {
            drop(queue);
            records.clear();
            records.resize(place.length(), 0);
            let read = self.disk.file.read_exact_at(records, place.start());
            read.map_err(Error::Spill)?;
            queue = lock(&self.disk.queue);
        }
        queue.free.give_back(place);
        Ok(())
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

    fn append(&self, list: &mut List, mut more: List) -> Result<(), Error> {
        list.blocks.append(&mut more.blocks);
        list.bytes += more.bytes - more.last.len() as u64;
        self.put(list, &more.last)
    }

    fn settle(&self) -> Result<(), Error> {
        let mut queue = lock(&self.disk.queue);
        loop {
            queue.check()?;
            if queue.bytes <= BESIDE {
                return Ok(());
            }
            queue = if queue.waiting.is_empty() {
                self.disk.wait(queue)
            } else {
                self.disk.write(queue)
            };
        }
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
            Some(Block::Written(place)) => self.read(&place, records)?,
            None => *records = std::mem::take(&mut list.last),
        }
        list.bytes -= records.len() as u64;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::{Claims, OutputName};

    /// The place in the scratch file of a block that was read is used again, and so
    /// is the memory of one that waited there.
    #[test]
    fn blocks_are_used_again() {
        // Two blocks of whole records in memory.
        let record = 30;
        let full = BLOCK / record * record;
        let blocks = blocks("again", record, 2 * full as u64);
        for round in 0..5_u8 {
            let mut list = List::default();
            let mut given = Vec::new();
            for i in 0..5 {
                given.extend(vec![round * 5 + i; full]);
            }
            given.extend(vec![255; record]);
            blocks.put(&mut list, &given).unwrap();
            let ends = list.blocks.iter().map(|block| match block {
                Block::Held(_) => 0,
                Block::Written(place) => place.start() + place.length() as u64,
            });
            let ends: Vec<u64> = ends.collect();
            assert_eq!(ends[..2], [0, 0], "round {round}");
            assert_eq!(ends.iter().max(), Some(&(3 * full as u64)), "round {round}");
            if round == 2 {
                blocks.forget(list);
                // The place of one that is written now is free after that.
                let mut queue = lock(&blocks.disk.queue);
                while !queue.writing.is_empty() {
                    queue = blocks.disk.wait(queue);
                }
                assert_eq!((queue.bytes, queue.waiting.len()), (0, 0));
                continue;
            }
            let (mut all, mut some) = (Vec::new(), Vec::new());
            loop {
                blocks.take(&mut list, &mut some).unwrap();
                if some.is_empty() {
                    break;
                }
                all.extend_from_slice(&some);
            }
            assert!(all == given && list.bytes == 0);
        }
        assert_eq!(blocks.held.load(Ordering::Relaxed), 0);
    }

    /// Blocks for a scratch file of this test.
    fn blocks(test: &str, record: usize, most: u64) -> Blocks {
        let output = format!("lasrust-blocks-{test}-{}", std::process::id());
        let output = std::env::temp_dir().join(output);
        let output = OutputName::new("test", output.to_str().unwrap()).unwrap();
        let output = Claims::new([]).unwrap().claim(&output, None).unwrap();
        let files = OutputFiles::new(false, None).unwrap();
        Blocks::new(files.scratch(&output).unwrap(), record, most)
    }

    /// Blocks of which none is in memory, and which only the test writes.
    fn by_hand(test: &str) -> Blocks {
        let blocks = blocks(test, 32, 0);
        blocks.writer.set(None).unwrap();
        blocks
    }

    fn full_block(blocks: &Blocks, value: u8) -> List {
        let mut list = List::default();
        blocks.put(&mut list, &vec![value; BLOCK]).unwrap();
        list
    }

    fn place(list: &List) -> u64 {
        match &list.blocks[0] {
            Block::Written(place) => place.start(),
            Block::Held(_) => panic!("a block is in memory"),
        }
    }

    /// Whoever reads a block that is written at this moment has it after that, not what
    /// the file held before.
    #[test]
    fn a_block_that_is_written_is_waited_for() {
        let blocks = by_hand("wait");
        let mut list = full_block(&blocks, 7);
        let (at, bytes) = lock(&blocks.disk.queue).next().unwrap();
        blocks.disk.file.write_all_at(&vec![0; BLOCK], at).unwrap();
        thread::scope(|scope| {
            let (sender, read) = std::sync::mpsc::channel();
            let of = &blocks;
            scope.spawn(move || {
                let mut records = Vec::new();
                let end = of.take(&mut list, &mut records);
                sender.send((end.is_ok(), records)).unwrap();
            });
            // However slow the thread is, it does not come before the block is written.
            let early = read.recv_timeout(std::time::Duration::from_millis(100));
            blocks.disk.file.write_all_at(&bytes, at).unwrap();
            lock(&blocks.disk.queue).wrote(at, bytes.len(), Ok(()));
            blocks.disk.changed.notify_all();
            assert!(early.is_err(), "it was read before it was written");
            assert!(read.recv().unwrap() == (true, bytes));
        });
    }

    /// The place of a block that is dropped while it is written is used again after that
    /// and not before, when the block would be written over the next one there.
    #[test]
    fn a_place_that_is_written_to_is_not_given_out() {
        let blocks = by_hand("place");
        let dropped = full_block(&blocks, 1);
        let at = place(&dropped);
        let (written, bytes) = lock(&blocks.disk.queue).next().unwrap();
        assert_eq!(written, at);
        blocks.forget(dropped);
        let next = full_block(&blocks, 2);
        assert_ne!(place(&next), at);
        lock(&blocks.disk.queue).wrote(at, bytes.len(), Ok(()));
        assert_eq!(place(&full_block(&blocks, 3)), at);
        assert_eq!(lock(&blocks.disk.queue).bytes, 2 * BLOCK as u64);
    }

    /// Only so much waits for the disk, also when no thread writes beside.
    #[test]
    fn settling_leaves_little_for_the_disk() {
        let blocks = by_hand("settle");
        let mut list = List::default();
        let given = vec![1; BESIDE as usize + 2 * BLOCK];
        blocks.put(&mut list, &given).unwrap();
        assert_eq!(lock(&blocks.disk.queue).bytes, given.len() as u64);
        blocks.settle().unwrap();
        assert_eq!(lock(&blocks.disk.queue).bytes, BESIDE);
    }

    /// The points of a chunk that failed take no memory and no room on the disk.
    #[test]
    fn points_that_waited_apart_are_given_back() {
        let blocks = blocks("apart", 32, BLOCK as u64);
        blocks.writer.set(None).unwrap();
        let of = Arc::new(Points {
            input: Input::new(blocks, 32, 0, None),
            by_chunk: true,
        });
        let mut list = List::default();
        let store = of.input.store();
        store.put(&mut list, &vec![1; 2 * BLOCK]).unwrap();
        let waits = || {
            (
                store.held.load(Ordering::Relaxed),
                lock(&store.disk.queue).bytes,
            )
        };
        assert_eq!(waits(), (BLOCK as u64, BLOCK as u64));
        drop(Apart {
            list,
            of: Arc::clone(&of),
        });
        assert_eq!(waits(), (0, 0));
        // One block fits in memory again, and the next takes the place of the other.
        let _held = full_block(store, 2);
        assert_eq!(place(&full_block(store, 3)), 0);
    }

    /// The first pass over the one file of a run begins early however large the budget,
    /// and over that of a chunk when its memory is full.
    #[test]
    fn the_first_pass_begins_early() {
        for budget in [1 << 30, 64 << 30] {
            let run = CopcMemory::of(budget, true);
            assert_eq!(run.begins, LEAST_MEMORY);
            assert!(run.begins < run.waiting);
            let chunk = CopcMemory::of(budget, false);
            assert_eq!(chunk.begins, chunk.waiting);
        }
    }

    /// Several threads give, take and forget at once, and each has what it gave.
    #[test]
    fn threads_share_the_scratch_file() {
        let blocks = blocks("share", 32, 0);
        thread::scope(|scope| {
            for by in 0..4_u8 {
                let blocks = &blocks;
                scope.spawn(move || {
                    for round in 0..20_u8 {
                        let mut list = List::default();
                        let given = vec![by * 20 + round; 3 * BLOCK + 32];
                        blocks.put(&mut list, &given).unwrap();
                        if round % 3 == 0 {
                            blocks.forget(list);
                            continue;
                        }
                        blocks.settle().unwrap();
                        let (mut all, mut some) = (Vec::new(), Vec::new());
                        while blocks.bytes(&list) > 0 {
                            blocks.take(&mut list, &mut some).unwrap();
                            all.extend_from_slice(&some);
                        }
                        assert!(all == given);
                    }
                });
            }
        });
    }

    /// Whoever comes next learns that a block could not be written.
    #[test]
    fn a_full_disk_is_told() {
        let blocks = blocks("full", 32, 0);
        let mut list = List::default();
        blocks.put(&mut list, &vec![1; BLOCK]).unwrap();
        let full = (io::ErrorKind::StorageFull, "full".into());
        lock(&blocks.disk.queue).failed = Some(full);
        let ends = [
            blocks.put(&mut List::default(), &vec![2; BLOCK]),
            blocks.settle(),
            blocks.take(&mut list, &mut Vec::new()),
        ];
        for end in ends {
            let Err(Error::Spill(error)) = end else {
                panic!("{end:?}");
            };
            assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        }
    }
}
