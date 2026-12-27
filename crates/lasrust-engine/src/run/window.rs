//! A window of the plan while its chunks run: the reads of its remote units, and
//! the pieces that its chunks share.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};

use lasrust_io::copc::CopcFile;
use lasrust_io::las::{CandidateRead, Candidates, LasFile, Selected, Selection};
use lasrust_io::{BatchRead, Error, ReadKind, Units};

use super::first::First;
use super::memory::{Admission, Kept, Shortfalls, keeping};
use super::shared::Shared;
use super::{Beside, RunSettings, lock};
use crate::plan::{Chunk, ChunkSource};
use crate::reads::{
    ChunkEstimate, Estimate, Extent, FilePiece, Mode, OpenSource, Plain, ReadError, ReadPlan,
    ReadUnit, Reader, Window, WindowUnit,
};

/// Whether the chunks of a run share units: those that cut files, by a grid, by
/// queries or by themselves (EN-12), and those by file that read their neighbours for
/// a buffer. Without one, each file is of one chunk.
pub(super) fn shares(plan: &ReadPlan<'_>) -> bool {
    let chunks = plan.chunks();
    if chunks.len() < 2 || plan.mode() == Mode::NoPoints {
        return false;
    }
    let shares = |c: Chunk| c.query().is_some() || c.piece().is_some() || c.sources().len() > 1;
    plan.pipeline().catalog().chunk != 0.0 || chunks.iter().any(shares)
}

/// Whether a piece of a file is read in one go after another: through a cursor when
/// the file has no usable chunk table or the chunk is longer than may be held
/// (IO-29), and in parts when its records take many bytes.
pub(super) fn is_serial(file: &LasFile, piece: &FilePiece, record_bytes: u64) -> bool {
    let bytes = piece.bytes();
    let most = if file.is_compressed() {
        file.source().max_unit_bytes()
    } else {
        record_bytes
    };
    piece.is_sequential() || bytes.end.saturating_sub(bytes.start) > most
}

/// The candidates of an index for a chunk (IO-48).
#[derive(Debug)]
pub(super) struct Indexed {
    pub(super) candidates: Arc<Candidates>,
    /// Their reads, by the first record of the unit of each, once one is asked for.
    reads: OnceLock<HashMap<u64, CandidateRead>>,
}

impl Indexed {
    /// Those of a chunk in a source, when it is read through an index: as the plan
    /// chooses them.
    pub(super) fn of(plain: &Plain, chunk: &Chunk, source: usize) -> Option<Self> {
        let (lax, region) = plain.lax().zip(chunk.region(source))?;
        let file = plain.file();
        let candidates = file.candidates(lax, &region, &as_stored(file)).into();
        Some(Self {
            candidates,
            reads: OnceLock::new(),
        })
    }

    /// The read of the candidates in the unit that begins with a record.
    pub(super) fn read(&self, file: &LasFile, start: u64) -> Result<Option<CandidateRead>, Error> {
        if let Some(reads) = self.reads.get() {
            return Ok(reads.get(&start).cloned());
        }
        let reads = file.candidate_reads(&self.candidates, &as_stored(file))?;
        let by_record = reads.into_iter().map(|r| (r.unit().records().start, r));
        // Another job may have been faster, with the same.
        let reads = self.reads.get_or_init(|| by_record.collect());
        Ok(reads.get(&start).cloned())
    }
}

/// The points of a file in its own scale, X, Y and Z alone.
fn as_stored(file: &LasFile) -> Selected {
    file.select(&Selection::of(<[&str; 0]>::default()))
}

/// A chunk that others decode for.
#[derive(Debug)]
pub(super) struct Other {
    pub(super) chunk: Chunk,
    /// The candidates in the sources with an index, once asked for.
    indexed: Mutex<HashMap<usize, Option<Arc<Indexed>>>>,
}

impl Other {
    pub(super) fn indexed(&self, source: &OpenSource<'_>, index: usize) -> Option<Arc<Indexed>> {
        let Reader::Plain(plain) = source.reader() else {
            return None;
        };
        plain.lax()?;
        let mut known = lock(&self.indexed);
        let found = known
            .entry(index)
            .or_insert_with(|| Indexed::of(plain, &self.chunk, index).map(Into::into));
        found.clone()
    }
}

/// What a chunk reads.
#[derive(Clone, Debug, Default)]
pub(super) struct Listed {
    /// Its units, in reading order.
    pub(super) units: Arc<[usize]>,
    /// What it is estimated to take, with what the run has learned.
    pub(super) estimate: ChunkEstimate,
    /// What it is estimated to keep of each of its sources, without that.
    pub(super) kept: Vec<Kept>,
    /// The memory that it is let in with.
    admitted: u64,
}

pub(super) struct WindowRun {
    places: Range<usize>,
    record_bytes: u64,
    /// Of every chunk, beside its estimate.
    beside: Beside,
    units: Vec<WindowUnit>,
    /// What each chunk reads, until it ended.
    chunks: Mutex<Vec<Option<Result<Listed, ReadError>>>>,
    /// The units that are fetched ahead, those of remote sources, and for each unit
    /// its number among them.
    ahead: Units,
    numbers: Vec<Option<usize>>,
    /// The other way round: the unit of each number.
    fetched: Vec<usize>,
    /// Of the remote units that a chunk reads in several batches, whose bytes are
    /// not kept, those that one began with.
    streamed: Mutex<HashSet<usize>>,
    is_remote: Vec<bool>,
    /// The units that several chunks need, and which these are.
    pub(super) shared: Shared,
    is_shared: Vec<bool>,
    others: Vec<OnceLock<Option<Other>>>,
}

/// The read of a unit of a remote source; `None` for one that needs none, that is
/// read by a cursor, or that cannot be opened, which who comes to it finds again.
pub(super) fn read_of(
    plan: &ReadPlan<'_>,
    open: &OpenSource<'_>,
    unit: &ReadUnit,
    record_bytes: u64,
) -> Result<Option<BatchRead>, Error> {
    match (open.reader(), unit) {
        (Reader::Plain(plain), ReadUnit::Piece(piece))
            if !is_serial(plain.file(), piece, record_bytes) =>
        {
            let source = Arc::clone(plain.file().source());
            Ok(Some(BatchRead::range(
                source,
                piece.bytes(),
                ReadKind::Points,
            )))
        }
        (Reader::Copc(file), ReadUnit::Node(node)) => {
            Ok(CopcFile::reads(file, std::slice::from_ref(node)).pop())
        }
        (Reader::Ept(dataset), ReadUnit::Tile(node)) => dataset.read_of(plan.sources(), node),
        _ => Ok(None),
    }
}

impl WindowRun {
    /// Hands the reads of the remote units over, in the order of the chunks. It
    /// waits for nothing: the sources are open.
    pub(super) fn new(plan: &ReadPlan<'_>, window: Window, settings: RunSettings) -> Self {
        let Window {
            places,
            units,
            chunks,
            of_sources,
        } = window;
        let shares = shares(plan);
        let mut sources = HashMap::new();
        let mut reads = Vec::new();
        let mut numbers = Vec::with_capacity(units.len());
        let mut is_shared = vec![false; units.len()];
        let mut is_serial_unit = vec![false; units.len()];
        let mut fetched = Vec::new();
        let mut is_remote = vec![false; units.len()];
        for (at, unit) in units.iter().enumerate() {
            let open = sources
                .entry(unit.source)
                .or_insert_with(|| plan.source(unit.source).ok());
            let Some(open) = open else {
                numbers.push(None);
                continue;
            };
            is_shared[at] = shares && unit.chunks > 1;
            is_remote[at] = open.location().is_remote();
            if let (Reader::Plain(plain), ReadUnit::Piece(piece)) = (open.reader(), &unit.unit) {
                is_serial_unit[at] = is_serial(plain.file(), piece, settings.record_bytes);
            }
            let read =
                is_remote[at].then(|| read_of(plan, open, &unit.unit, settings.record_bytes));
            let read = read.and_then(Result::ok).flatten();
            numbers.push(read.map(|read| {
                reads.push(read);
                fetched.push(at);
                reads.len() - 1
            }));
        }
        let mut needed: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); units.len()];
        let mut ahead = Vec::with_capacity(chunks.len());
        for (place, listed) in places.clone().zip(&chunks) {
            // The bytes are kept for the others beside their points, for which there
            // may be no room (IO-12).
            let mut own = Vec::new();
            for &unit in listed.iter().flat_map(|(units, _)| units) {
                own.extend(numbers[unit]);
                if is_shared[unit] {
                    needed[unit].insert(place);
                }
            }
            ahead.push(own);
        }
        let shared = Shared::new(settings.shared_bytes);
        for (unit, places) in needed.into_iter().enumerate() {
            if is_shared[unit] {
                shared.add(unit, places, is_remote[unit], is_serial_unit[unit]);
            }
        }
        let others = chunks.iter().map(|_| OnceLock::new()).collect();
        let extents: HashMap<usize, Option<Extent>> = sources
            .into_iter()
            .map(|(index, open)| (index, open.map(|open| open.extent())))
            .collect();
        let listed = places.clone().zip(chunks).zip(of_sources);
        let listed = listed.map(|((place, chunk), of_sources)| {
            chunk.map(|(units, mut estimate)| {
                if settings.gathers {
                    estimate = estimate.gathering();
                }
                let chunk = plan.chunks().get(place);
                let sources = chunk.iter().flat_map(|chunk| chunk.sources());
                let of_source = |(source, of): (&ChunkSource, Estimate)| Kept {
                    source: source.index,
                    points: of.kept,
                    decoded: of.decoded as f64,
                    extent: extents.get(&source.index).copied().flatten(),
                    by_boxes: false,
                };
                let kept = sources.zip(of_sources).map(of_source).collect();
                Listed {
                    units: units.into(),
                    estimate,
                    kept,
                    admitted: 0,
                }
            })
        });
        Self {
            others,
            chunks: Mutex::new(listed.map(Some).collect()),
            ahead: Units::new(reads, ahead),
            places,
            record_bytes: settings.record_bytes,
            beside: settings.beside,
            units,
            numbers,
            shared,
            is_shared,
            fetched,
            streamed: Mutex::default(),
            is_remote,
        }
    }

    pub(super) fn places(&self) -> &Range<usize> {
        &self.places
    }

    /// What a chunk is expected to read, when it was listed.
    pub(super) fn expected(&self, place: usize) -> Option<ChunkEstimate> {
        match lock(&self.chunks).get(place.checked_sub(self.places.start)?)? {
            Some(Ok(listed)) => Some(listed.estimate),
            _ => None,
        }
    }

    pub(super) fn unit(&self, unit: usize) -> &WindowUnit {
        &self.units[unit]
    }

    /// The number of a unit among those that are fetched ahead.
    pub(super) fn number(&self, unit: usize) -> Option<usize> {
        self.numbers[unit]
    }

    /// A chunk begins with a unit that is read in several batches: whether it comes
    /// over the network once more.
    pub(super) fn is_read_again(&self, unit: usize) -> bool {
        self.is_remote[unit] && !lock(&self.streamed).insert(unit)
    }

    pub(super) fn is_shared(&self, unit: usize) -> bool {
        self.is_shared[unit]
    }

    /// What a chunk is let in with. The error of its units goes with it.
    pub(super) fn admission(
        &self,
        plan: &ReadPlan<'_>,
        place: usize,
        batches: usize,
        memory: u64,
    ) -> Result<Admission, ReadError> {
        let mut chunks = lock(&self.chunks);
        let listed = &mut chunks[place - self.places.start];
        match listed {
            Some(Ok(listed)) => {
                let admission = self.admit(plan, listed, batches, memory);
                listed.admitted = admission.estimate;
                Ok(admission)
            }
            _ => match listed.take() {
                Some(Err(error)) => Err(error),
                _ => Ok(Admission::NONE),
            },
        }
    }

    /// What a chunk that is about to start is let in with, by what the run has
    /// learned since its window was listed: the boxes of the pieces of a file, and
    /// how far the estimates of a source fell short. A chunk that streams holds
    /// batches, whose size was known. `None` when nothing is there to correct.
    pub(super) fn revised(
        &self,
        plan: &ReadPlan<'_>,
        place: usize,
        batches: usize,
        memory: u64,
        shortfalls: &Mutex<Shortfalls>,
    ) -> Option<Admission> {
        if plan.mode() != Mode::Loaded {
            return None;
        }
        let mut chunks = lock(&self.chunks);
        let listed = chunks.get_mut(place.checked_sub(self.places.start)?)?;
        let Some(Ok(listed)) = listed else {
            return None;
        };
        let chunk = self.other(plan, place)?;
        let mut sum = 0.0;
        for kept in &mut listed.kept {
            // It is open: the chunk is not done with it.
            let source = plan.source(kept.source).ok()?;
            if let Some(points) = source.kept_by_boxes(&chunk.chunk, kept.source) {
                (kept.points, kept.by_boxes) = (points, true);
            }
            sum += lock(shortfalls).corrected(*kept);
        }
        listed.estimate = keeping(listed.estimate, sum);
        let admission = self.admit(plan, listed, batches, memory);
        listed.admitted = admission.estimate;
        Some(admission)
    }

    /// The most memory that a chunk may take which runs or is about to start: as long
    /// as the points that it keeps are estimated by the box that a source declares,
    /// what the first units of the source say of that box (EN-24). It is asked for each
    /// chunk that runs, for each that is to start: where all points that it decodes
    /// take no more than `little` nothing is looked up.
    pub(super) fn at_most(
        &self,
        place: usize,
        little: u64,
        shortfalls: &Mutex<Shortfalls>,
        first: &First,
    ) -> Option<u64> {
        let chunks = lock(&self.chunks);
        let listed = chunks.get(place.checked_sub(self.places.start)?)?;
        let listed = listed.as_ref()?.as_ref().ok()?;
        let with = |points: f64| {
            let more = (points - listed.estimate.reads.kept).max(0.0);
            // Saturates.
            let more = (more * listed.estimate.per_point).ceil() as u64;
            listed.admitted.saturating_add(more)
        };
        let all = with(listed.estimate.reads.decoded as f64);
        if all <= little {
            return Some(all);
        }
        let shortfalls = lock(shortfalls);
        let estimated = |kept: &Kept| shortfalls.corrected(*kept).min(kept.decoded);
        Some(with(first.at_most(&listed.kept, estimated)))
    }

    /// What a chunk reads that has not ended.
    fn listed(&self, place: usize) -> Option<Listed> {
        let at = place.checked_sub(self.places.start)?;
        let chunks = lock(&self.chunks);
        chunks.get(at)?.as_ref()?.as_ref().ok().cloned()
    }

    fn admit(
        &self,
        plan: &ReadPlan<'_>,
        listed: &Listed,
        batches: usize,
        memory: u64,
    ) -> Admission {
        // One that a cursor reads gives many batches.
        let is_long = |&unit: &usize| match &self.units[unit].unit {
            ReadUnit::Piece(piece) => {
                let bytes = piece.bytes();
                piece.is_sequential() || bytes.end.saturating_sub(bytes.start) > self.record_bytes
            }
            _ => false,
        };
        let units = &listed.units;
        let count = if units.iter().any(is_long) {
            batches
        } else {
            units.len()
        };
        let estimate = &listed.estimate;
        let beside = self.beside.of(estimate.reads.decoded);
        let memory = memory.saturating_sub(beside);
        let mut admission = Admission::of(estimate, plan.mode(), count, batches, memory);
        admission.estimate = admission.estimate.saturating_add(beside);
        admission
    }

    /// What a chunk that runs reads, and what it was let in with.
    pub(super) fn begin(
        &self,
        plan: &ReadPlan<'_>,
        place: usize,
        batches: usize,
        memory: u64,
    ) -> (Listed, Admission) {
        match self.listed(place) {
            Some(listed) => {
                let admission = self.admit(plan, &listed, batches, memory);
                (listed, admission)
            }
            // The runner tells the error of a chunk that has one.
            _ => (Listed::default(), Admission::NONE),
        }
    }

    /// The units of a chunk that are fetched ahead, as they arrive. Bytes that were
    /// dropped are not fetched again for a chunk whose points wait.
    pub(super) fn arrivals(&self, place: usize) -> lasrust_io::ChunkUnits {
        let start = self.places.start;
        let has_points = |chunk: usize, number: usize| {
            let unit = self.fetched[number];
            self.is_shared[unit] && self.shared.has_points(unit, start + chunk)
        };
        self.ahead.chunk_with(place - start, has_points)
    }

    /// The chunk will not read, or no more.
    pub(super) fn leave(&self, place: usize) {
        let _ = lock(&self.chunks)[place - self.places.start].take();
        self.ahead.skip(place - self.places.start);
    }

    /// Another chunk of the window, whose points are picked with those of the one
    /// that decodes.
    pub(super) fn other(&self, plan: &ReadPlan<'_>, place: usize) -> Option<&Other> {
        let slot = self.others.get(place.checked_sub(self.places.start)?)?;
        let of = || {
            let chunk = plan.chunks().get(place)?;
            let indexed = Mutex::default();
            Some(Other { chunk, indexed })
        };
        slot.get_or_init(of).as_ref()
    }
}
