//! Which chunks share a read unit, and how many need it: some chunks that follow
//! each other at a time, so that the units of all chunks of a run are never
//! listed at once (EN-42).

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::error::ReadError;
use super::units::{ReadUnit, Reader, UnitId};
use super::{ChunkEstimate, Estimate, ReadPlan};

/// How far a [`Window`] goes. It ends before the first chunk that would take it
/// beyond one of these, but holds one chunk at least.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowLimits {
    /// The most chunks.
    pub chunks: usize,
    /// The most units, each counted once for each chunk that needs it.
    pub units: usize,
    /// The most sources, each of which is open: a file descriptor, and the
    /// hierarchy of a COPC file.
    pub sources: usize,
}

impl Default for WindowLimits {
    /// 4,096 chunks, 128 sources and a million units, some 250 MB for units that
    /// no two chunks share: far more than run at once, so that few units lie on
    /// both sides of the end of a window.
    fn default() -> Self {
        Self {
            chunks: 4096,
            units: 1 << 20,
            sources: 128,
        }
    }
}

/// A unit that chunks of a window read.
#[derive(Clone, Debug)]
pub struct WindowUnit {
    /// Its source, by its place in the catalog.
    pub source: usize,
    /// The unit, whole: of a piece of which an index gives candidates, the
    /// piece. Each chunk checks its points against its own
    /// [`candidates`](super::SourceUnits::candidates).
    pub unit: ReadUnit,
    /// Its bytes, estimated for a tile (IO-42).
    pub bytes: u64,
    /// How many chunks of the window need it.
    pub chunks: u32,
    /// The place of the last of them.
    pub last: usize,
}

/// The units of chunks that follow each other, each unit once, in the order of
/// the first chunk that needs it: what the cache of read units is told (IO-12),
/// and the order in which they are read ahead (IO-14).
///
/// A unit that chunks of two windows need is in both, and is read for each.
#[derive(Debug)]
pub struct Window {
    /// The places of its chunks ([`Chunk::place`](crate::plan::Chunk::place)).
    pub places: Range<usize>,
    /// The units.
    pub units: Vec<WindowUnit>,
    /// For each chunk, the units that it needs, by their index in
    /// [`units`](Self::units), and what it takes: no units, and its cells
    /// alone, for a chunk that reads no points. The error of a chunk whose units cannot be listed is that of
    /// the chunk, or of the run when it says so ([`ReadError::concerns_run`]):
    /// the window then ends with that chunk.
    pub chunks: Vec<Result<(Vec<usize>, ChunkEstimate), ReadError>>,
    /// For each chunk, what it reads of each of its sources, in their order; none for
    /// one without units.
    pub of_sources: Vec<Vec<Estimate>>,
}

/// A plain file that several queries read: it is decoded once, and its points
/// are routed to their chunks (IO-50).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Routed {
    /// The file, by its place in the catalog.
    pub source: usize,
    /// The places of the chunks, in order: two at least, each of which shares a
    /// unit of the file with another.
    pub places: Vec<usize>,
}

impl ReadPlan<'_> {
    /// Lists the units of the chunks from a place on, as far as `limits` allow.
    /// `None` when there is no chunk at that place. The next window begins at the
    /// end of its [`places`](Window::places).
    ///
    /// Every source that these chunks read is opened, and stays open until its
    /// chunks are [`done`](Self::done); of a remote dataset the hierarchy is read
    /// for their regions, and not for those of later chunks (EN-14).
    pub fn window(&self, from: usize, limits: WindowLimits) -> Option<Window> {
        let mut window = Window {
            places: from..from,
            units: Vec::new(),
            chunks: Vec::new(),
            of_sources: Vec::new(),
        };
        let mut known: HashMap<(usize, UnitId), usize> = HashMap::new();
        let mut errors = self.open(&self.ahead(from, limits));
        let mut open: HashSet<usize> = HashSet::new();
        let mut listed = 0usize;
        while let Some(chunk) = self.chunks().get(window.places.end) {
            if window.chunks.len() >= limits.chunks.max(1) {
                break;
            }
            let place = chunk.place();
            if !self.reads(&chunk) {
                window
                    .chunks
                    .push(Ok((Vec::new(), self.without_points(&chunk))));
                window.of_sources.push(Vec::new());
                window.places.end += 1;
                continue;
            }
            let new = chunk.sources().iter().filter(|s| !open.contains(&s.index));
            if !window.chunks.is_empty() && open.len() + new.count() > limits.sources {
                break;
            }
            open.extend(chunk.sources().iter().map(|s| s.index));
            let failed = chunk.sources().iter().find_map(|s| errors.remove(&s.index));
            let reads = match failed.map_or_else(|| self.units(&chunk), Err) {
                Ok(reads) => reads,
                Err(error) => {
                    // Such as a server that does not answer: each later chunk
                    // would wait for it as long again.
                    let ends = error.concerns_run();
                    window.chunks.push(Err(error));
                    window.of_sources.push(Vec::new());
                    window.places.end += 1;
                    if ends {
                        break;
                    }
                    continue;
                }
            };
            let count: usize = reads.sources.iter().map(|s| s.units.len()).sum();
            if !window.chunks.is_empty() && listed.saturating_add(count) > limits.units {
                break;
            }
            listed += count;
            let of_sources = reads.sources.iter().map(|s| s.estimate);
            window.of_sources.push(of_sources.collect());
            let mut units = Vec::with_capacity(count);
            for (source, of_source) in chunk.sources().iter().zip(reads.sources) {
                for unit in of_source.units {
                    let at = match known.entry((source.index, unit.unit.id())) {
                        Entry::Occupied(at) => *at.get(),
                        Entry::Vacant(at) => {
                            window.units.push(WindowUnit {
                                source: source.index,
                                unit: match unit.unit {
                                    ReadUnit::Candidates { piece, .. } => ReadUnit::Piece(piece),
                                    unit => unit,
                                },
                                bytes: unit.bytes,
                                chunks: 0,
                                last: place,
                            });
                            *at.insert(window.units.len() - 1)
                        }
                    };
                    window.units[at].chunks += 1;
                    window.units[at].last = place;
                    units.push(at);
                }
            }
            window.chunks.push(Ok((units, reads.estimate)));
            window.places.end += 1;
        }
        (!window.chunks.is_empty()).then_some(window)
    }

    /// The sources of the chunks from a place on, as many chunks and sources as a
    /// window may have.
    fn ahead(&self, from: usize, limits: WindowLimits) -> Vec<usize> {
        let (mut all, mut seen) = (Vec::new(), HashSet::<usize>::new());
        let places = from..from.saturating_add(limits.chunks.max(1));
        for chunk in places.map_while(|place| self.chunks().get(place)) {
            if !self.reads(&chunk) {
                continue;
            }
            let own = chunk.sources().iter().map(|s| s.index);
            let new: Vec<usize> = own.filter(|index| !seen.contains(index)).collect();
            if !all.is_empty() && all.len() + new.len() > limits.sources {
                break;
            }
            seen.extend(&new);
            all.extend(new);
        }
        all
    }

    /// The plain files that several queries of a window read, in the order of the
    /// catalog. Files with an octree are not among them: their units are shared
    /// one by one, by the cache of read units.
    pub fn routed(&self, window: &Window) -> Vec<Routed> {
        let mut found: Vec<Routed> = Vec::new();
        let mut at: HashMap<usize, usize> = HashMap::new();
        for (place, units) in window.places.clone().zip(&window.chunks) {
            let of_query = || {
                self.chunks()
                    .get(place)
                    .is_some_and(|c| c.query().is_some())
            };
            let Ok((units, _)) = units else {
                continue;
            };
            if units.is_empty() || !of_query() {
                continue;
            }
            for unit in units.iter().map(|&unit| &window.units[unit]) {
                let is_plain = matches!(unit.unit, ReadUnit::Piece(_));
                if !is_plain || unit.chunks < 2 {
                    continue;
                }
                let of_source = *at.entry(unit.source).or_insert_with(|| {
                    found.push(Routed {
                        source: unit.source,
                        places: Vec::new(),
                    });
                    found.len() - 1
                });
                let places = &mut found[of_source].places;
                if places.last() != Some(&place) {
                    places.push(place);
                }
            }
        }
        found.sort_unstable_by_key(|routed| routed.source);
        found
    }

    /// Whether a unit that a window lists may still hold points of a chunk, now
    /// that others have decoded some of the file: to be asked before it is
    /// decoded (IO-49). `true` for one that no box is learned of, and for those
    /// that an index chose, which are checked against it whatever was learned.
    pub fn may_hold(&self, unit: &WindowUnit, place: usize) -> Result<bool, ReadError> {
        let (ReadUnit::Piece(piece), Some(chunk)) = (&unit.unit, self.chunks().get(place)) else {
            return Ok(true);
        };
        let open = self.source(unit.source)?;
        Ok(match open.reader() {
            Reader::Plain(plain) => {
                let region = chunk.region(unit.source);
                plain.lax().is_some() || plain.boxes().may_hold(&piece.records(), region.as_ref())
            }
            _ => true,
        })
    }
}
