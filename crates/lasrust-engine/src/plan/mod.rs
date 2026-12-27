//! The chunks of a run: their order, names and regions, and which chunk owns a
//! point (4.4 of the specification, EN-12, EN-15).
//!
//! [`Chunks::new`] makes them from the boxes of the sources, in catalog order,
//! and nothing else: no file is read here. [`Chunks::split`] cuts those that
//! hold too many points, by an estimate that its caller makes. A [`Chunk`]
//! says which sources it reads and in which region, and gives the test that
//! tells its points ([`Chunk::test`], [`PointTest`]).
//!
//! A chunk is described when it is asked for ([`Chunks::get`]): the list of its
//! sources can be as long as the catalog, and there can be a million chunks.
//! What is kept of each is a few bytes (EN-42).
//!
//! The rules are those of lasR (`FileCollection`), read in
//! `src/LASRcore/FileCollection.cpp` at `c16f7aa9` (GPL-3.0; see
//! `THIRD_PARTY.md`), with the differences V1, V13, V45 and V201.

mod boxes;
mod buffer;
mod chunk;
mod error;
mod known;
mod owner;
#[cfg(test)]
pub(crate) mod random;
mod split;
mod squares;
mod whose;

use std::sync::{Arc, OnceLock};

use lasrust_core::BoundingBox;
use lasrust_io::{CatalogSource, Location};

use crate::pipeline::{Area, Query};
pub(crate) use boxes::Boxes;
use boxes::{Edges, edges, grown, touch};
pub(crate) use chunk::{Clip, Share};
use owner::Cell;
use squares::{Lattice, Square};

pub(crate) use buffer::LargerBuffer;
pub use buffer::{Buffer, Need, add_up};
pub(crate) use buffer::{is_raised, of_pieces};
pub use chunk::{Chunk, ChunkSource, Core, CoreArea, Piece, box_to_read};
pub use error::{PlanError, QueryMissed};
pub use known::Known;
pub use owner::{Place, PointTest};
pub use split::Split;
pub(crate) use whose::Owners;

/// The most chunks that a run by grid may have, and the most pieces that the
/// split of its chunks may make (EN-42): a chunk size given in the wrong unit
/// would otherwise ask for more than any memory holds. Chunks by file and by
/// query have no limit: their number is that of what the user gave.
pub const MAX_CHUNKS: usize = 1_000_000;

/// lasR looks for the file that holds the centre of a chunk within this
/// distance.
const CENTRE: f64 = 1e-8;

/// What the chunks need to know of a source.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// The name that its chunks are given, or begin with ([`stem`]).
    pub stem: String,
    /// Its declared box: that of the VPC which lists it, when one does (D190),
    /// else that of its header.
    pub bounds: BoundingBox,
}

impl Source {
    /// A source of a catalog.
    pub fn of(source: &CatalogSource) -> Self {
        Self {
            stem: stem(source.location()),
            bounds: source.bounds(),
        }
    }
}

/// The name of a file without its extension and without `.copc` before it
/// (DM-17), as lasR takes it: `tile` for `/data/tile.copc.laz`, `ept` for the
/// `ept.json` of a dataset. That of a remote file is taken from its path, as
/// it is written, without the query string.
pub fn stem(location: &Location) -> String {
    let name = match location {
        Location::Local(path) => {
            let stem = path.given().file_stem();
            let stem = stem.unwrap_or(path.given().as_os_str());
            stem.to_string_lossy().into_owned()
        }
        // Printed without the query string (IO-4).
        remote => {
            let text = remote.to_string();
            let name = text.rsplit('/').next().unwrap_or_default();
            let end = name.rfind('.').unwrap_or(name.len());
            name[..end].to_owned()
        }
    };
    match name.strip_suffix(".copc") {
        Some(before) if !before.is_empty() => before.to_owned(),
        _ => name,
    }
}

/// How the sources of a run are cut into chunks.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cutting<'a> {
    /// The size of the squares of a run by grid (DM-18), 0 for none.
    pub chunk: f64,
    /// The queries of the reader (DM-19), in order: circles first when there
    /// are both kinds, as [`pipeline::read`](crate::pipeline::read) gives
    /// them. Empty for none.
    pub queries: &'a [Query],
    /// Whether each source makes no chunk and serves as a buffer only (DM-17).
    /// Its length is checked in every case; it is used by file only, as in
    /// lasR.
    pub noprocess: Option<&'a [bool]>,
    /// The buffer of the run (EN-15); [`Buffer::NONE`] with
    /// `independent_files`.
    pub buffer: Buffer,
}

/// The chunks of a run, in order.
#[derive(Clone, Debug)]
pub struct Chunks {
    sources: Vec<Source>,
    /// The boxes of the sources.
    boxes: Boxes,
    /// The box of the catalog.
    catalog: BoundingBox,
    /// What the queries are clipped to.
    area: Option<Arc<Area>>,
    buffer: Buffer,
    /// That of the pieces of files that are run alone, in their own file.
    of_pieces: Option<Buffer>,
    cut: Cut,
    /// The chunks, in the order of DM-17 to DM-19, the pieces of one that was
    /// split in its place.
    entries: Vec<Entry>,
    /// What the pieces among them own.
    pieces: Vec<PieceOf>,
    missed: Vec<QueryMissed>,
}

/// How the chunks were made.
#[derive(Clone, Debug)]
enum Cut {
    /// By file, with the sources that make no chunk.
    File { noprocess: Option<Vec<bool>> },
    /// By grid, with the squares that touch a source, in order: chunk `i` is
    /// that of square `i`.
    Grid {
        lattice: Lattice,
        squares: Vec<Square>,
    },
    /// By query. The boxes of the queries are made when a point is first
    /// looked for.
    Query {
        queries: Vec<Query>,
        boxes: OnceLock<Boxes>,
    },
}

/// The boxes of queries, made when they are first asked for.
fn boxes_of<'b>(queries: &[Query], boxes: &'b OnceLock<Boxes>) -> &'b Boxes {
    boxes.get_or_init(|| Boxes::new(queries.iter().map(|q| chunk::reach_of(q, 0.0))))
}

/// A chunk, or a piece of one.
#[derive(Clone, Copy, Debug)]
struct Entry {
    /// The index of the chunk: that of its source, square or query.
    index: u32,
    /// Its place in `Chunks::pieces`.
    piece: Option<u32>,
}

/// A piece of a chunk that was split.
#[derive(Clone, Copy, Debug)]
struct PieceOf {
    number: u32,
    cell: Cell,
}

/// Queries that a chunk comes after ([`Chunks::earlier`]).
#[derive(Clone, Debug, Default)]
pub(crate) struct Earlier {
    queries: Vec<Query>,
    /// Where there are many.
    boxes: Option<Boxes>,
}

impl Earlier {
    /// The most queries that are each asked for a point.
    const FEW: usize = 8;

    fn new(queries: Vec<Query>) -> Self {
        let is_many = queries.len() > Self::FEW;
        let boxes = is_many.then(|| Boxes::new(queries.iter().map(|q| chunk::reach_of(q, 0.0))));
        Self { queries, boxes }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.queries.is_empty()
    }

    /// Whether one of them owns a point, as far as its place says it: one outside the
    /// declared box of its source, which that query did not read, is not told apart
    /// (DM-24).
    #[inline]
    pub(crate) fn own(&self, x: f64, y: f64) -> bool {
        let holds = |query: &Query| chunk::shape_of(query).contains(x, y);
        match &self.boxes {
            None => self.queries.iter().any(holds),
            Some(boxes) => boxes.any([x, y, x, y], |i| holds(&self.queries[i as usize])),
        }
    }
}

/// The rectangles of an area cut along the multiples of the `chunk` option, without those
/// that the area does not touch: each from north to south, then from west to east.
fn in_squares(
    cutting: &Cutting<'_>,
    catalog: BoundingBox,
    area: &Area,
) -> Result<Vec<Query>, PlanError> {
    // As it is checked for the squares of a run by grid.
    Lattice::new(&catalog, cutting.chunk)?;
    let mut all = Vec::new();
    for query in cutting.queries {
        let Query::Rectangle(b) = query else {
            return Err(PlanError::ChunkWithQueries);
        };
        let (of, most) = (edges(b), MAX_CHUNKS - all.len());
        let c = edges(&catalog);
        let [low, high] =
            [[0, 1], [2, 3]].map(|at| at.map(|i| of[i].max(c[i % 2]).min(c[i % 2 + 2])));
        // Without end where the rectangle does not end inside the catalog.
        let cols = split::strips(cutting.chunk, low[0], high[0], most)?;
        let rows = split::strips(cutting.chunk, low[1], high[1], most)?;
        if rows.len().saturating_mul(cols.len()) > most {
            return Err(PlanError::TooMany);
        }
        let before = all.len();
        for [south, north] in rows.iter().rev() {
            for [west, east] in &cols {
                let square = [
                    west.unwrap_or(of[0]),
                    south.unwrap_or(of[1]),
                    east.unwrap_or(of[2]),
                    north.unwrap_or(of[3]),
                ];
                if area.touches(square) {
                    all.extend(owner::boxed(square).map(Query::Rectangle));
                }
            }
        }
        if all.len() == before {
            all.push(*query);
        }
    }
    Ok(all)
}

/// Whether the chunks of a run own a point ([`Chunks::standing`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Standing {
    /// It is a core point of a chunk that reads its source: of one, or of each
    /// query that it lies in.
    Owned,
    /// No chunk reads it as a core point although the run asks for it: it lies
    /// in a square that was left out, or in a chunk that does not read its
    /// source. Only a point outside the declared box of its source can (DM-24).
    Lost,
    /// The run does not ask for it: its source is `noprocess`, or it lies in
    /// no query.
    NotAsked,
}

impl Chunks {
    /// The chunks of a run over these sources, in catalog order.
    ///
    /// # Errors
    ///
    /// No source; `noprocess` with another number of values than there are
    /// sources (EN-7); `chunk` with queries (DM-19), or a `chunk` that makes no
    /// grid over the catalog or more than [`MAX_CHUNKS`] chunks; a circle that
    /// is no disc.
    pub fn new(sources: Vec<Source>, cutting: &Cutting<'_>) -> Result<Self, PlanError> {
        Self::within(sources, cutting, None)
    }

    /// The same with the points of an area alone (ST-41). A place that two rectangles
    /// have is of the first; and a `chunk` cuts them into squares.
    ///
    /// # Errors
    ///
    /// Those of [`new`](Self::new).
    pub fn within(
        sources: Vec<Source>,
        cutting: &Cutting<'_>,
        area: Option<&Arc<Area>>,
    ) -> Result<Self, PlanError> {
        let count = u32::try_from(sources.len()).map_err(|_| PlanError::TooMany)?;
        let catalog = sources.iter().map(|s| edges(&s.bounds)).reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        });
        let catalog = catalog.and_then(owner::boxed).ok_or(PlanError::NoSource)?;
        if let Some(noprocess) = cutting.noprocess
            && noprocess.len() != sources.len()
        {
            return Err(PlanError::Noprocess {
                given: noprocess.len(),
                sources: sources.len(),
            });
        }
        let boxes = Boxes::new(sources.iter().map(|s| edges(&s.bounds)));
        let whole = |index| Entry { index, piece: None };
        let mut missed = Vec::new();
        let (cut, entries) = if !cutting.queries.is_empty() {
            let queries = match area {
                _ if cutting.chunk == 0.0 => cutting.queries.to_vec(),
                Some(area) => in_squares(cutting, catalog, area)?,
                None => return Err(PlanError::ChunkWithQueries),
            };
            let mut entries = Vec::new();
            for (index, query) in (0..).zip(&queries) {
                chunk::box_of(query).ok_or(PlanError::Query { index })?;
                let around = chunk::reach_of(query, cutting.buffer.width());
                if boxes.any(around, |_| true) {
                    entries.push(whole(index));
                } else {
                    let query = *query;
                    missed.push(QueryMissed { index, query });
                }
            }
            let boxes = OnceLock::new();
            (Cut::Query { queries, boxes }, entries)
        } else if cutting.chunk != 0.0 {
            let lattice = Lattice::new(&catalog, cutting.chunk)?;
            let squares = lattice.touched(&boxes)?;
            let entries = (0..).zip(&squares).map(|(i, _)| whole(i)).collect();
            (Cut::Grid { lattice, squares }, entries)
        } else {
            let noprocess = cutting.noprocess.map(<[bool]>::to_vec);
            let makes = |i: &u32| !noprocess.as_ref().is_some_and(|n| n[*i as usize]);
            let entries = (0..count).filter(makes).map(whole).collect();
            (Cut::File { noprocess }, entries)
        };
        Ok(Self {
            sources,
            boxes,
            catalog,
            area: area.cloned(),
            buffer: cutting.buffer,
            of_pieces: None,
            cut,
            entries,
            pieces: Vec::new(),
            missed,
        })
    }

    /// The number of chunks: 0 when every source is `noprocess` or no query
    /// meets a source.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The boxes of the sources that are `noprocess`, in a run by file.
    pub fn not_asked(&self) -> impl Iterator<Item = BoundingBox> + '_ {
        let flags = match &self.cut {
            Cut::File { noprocess } => noprocess.as_deref(),
            _ => None,
        };
        let sources = flags.unwrap_or_default().iter().zip(&self.sources);
        sources.filter(|(is, _)| **is).map(|(_, s)| s.bounds)
    }

    /// Whether there is no chunk.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether there are several, the pieces of one that was split taken as one.
    pub(crate) fn has_several(&self) -> bool {
        // They are in the order of their indexes.
        let ends = (self.entries.first(), self.entries.last());
        matches!(ends, (Some(first), Some(last)) if first.index != last.index)
    }

    /// The chunk at a place in the order, from 0. The place is not its index
    /// ([`Chunk::index`]).
    pub fn get(&self, place: usize) -> Option<Chunk> {
        let entry = self.entries.get(place)?;
        Some(self.describe(place, entry))
    }

    /// The chunks in order, each described when it is reached.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = Chunk> + '_ {
        let entries = self.entries.iter().enumerate();
        entries.map(|(place, entry)| self.describe(place, entry))
    }

    /// The sources, in catalog order.
    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    /// The box of the catalog.
    pub fn bounds(&self) -> BoundingBox {
        self.catalog
    }

    /// The same for files that are run alone (`independent_files`), made without a buffer:
    /// the pieces of one that is [split](Self::split) have this, of points of their own
    /// file and of no other, as in a run over that file (D452).
    #[must_use]
    pub fn with_buffer_of_pieces(self, buffer: Buffer) -> Self {
        Self {
            of_pieces: Some(buffer),
            ..self
        }
    }

    /// The buffer of the run, which files that are run alone have not, but for their
    /// pieces ([`buffer_of`](Self::buffer_of)).
    pub fn buffer(&self) -> Buffer {
        self.buffer
    }

    /// The buffer of the pieces of files that are run alone; `None` in any other run.
    pub(crate) fn buffer_of_pieces(&self) -> Option<Buffer> {
        self.of_pieces
    }

    /// How far around it a chunk has the rasters that are loaded from files: the buffer of
    /// the run, also for files that are run alone, which exclude the points of their
    /// neighbours and not a raster (D457).
    pub(crate) fn buffer_of_rasters(&self) -> Buffer {
        self.of_pieces.unwrap_or(self.buffer)
    }

    /// The buffer of a chunk: that of the run, or that of a piece.
    pub fn buffer_of(&self, chunk: &Chunk) -> Buffer {
        self.buffer_at(chunk.piece().is_some())
    }

    fn buffer_at(&self, is_piece: bool) -> Buffer {
        let of_pieces = self.of_pieces.filter(|_| is_piece);
        of_pieces.unwrap_or(self.buffer)
    }

    /// The box beyond which there is no point for a chunk: that of the catalog, or of its
    /// file when that is run alone.
    pub(crate) fn bounds_of(&self, chunk: &Chunk) -> BoundingBox {
        let core = match self.of_pieces {
            Some(_) => chunk.core().bounds(),
            None => return self.catalog,
        };
        let whole = chunk.piece().map(|piece| piece.whole);
        whole.or(core).unwrap_or(self.catalog)
    }

    /// How far around it a piece of a file that is run alone has the points of that file
    /// (D452); `None` where no such file was split.
    pub fn width_of_pieces(&self) -> Option<f64> {
        let of_pieces = self.of_pieces.filter(|_| self.has_pieces());
        of_pieces.map(|buffer| buffer.width())
    }

    /// Whether a chunk was split.
    pub(crate) fn has_pieces(&self) -> bool {
        !self.pieces.is_empty()
    }

    /// What helps where the buffer was too small.
    pub(crate) fn larger_buffer(&self) -> LargerBuffer {
        LargerBuffer {
            than: self.width_of_pieces().unwrap_or(self.buffer.width()),
            is_alone: self.of_pieces.is_some(),
        }
    }

    /// The queries that meet no source and make no chunk, each a warning of
    /// the run (DM-19).
    pub fn missed(&self) -> &[QueryMissed] {
        &self.missed
    }

    /// Whether a chunk owns a point of a source, by the coordinates that the
    /// source gives (DM-24). To be asked for the points outside the declared
    /// box of the source: every other one that the run asks for is owned. A
    /// split changes nothing in it.
    ///
    /// # Panics
    ///
    /// When there is no such source.
    pub fn standing(&self, source: usize, x: f64, y: f64) -> Standing {
        let bounds = edges(&self.sources[source].bounds);
        let reach = self.buffer.reach();
        match &self.cut {
            Cut::File { noprocess } => match noprocess {
                Some(noprocess) if noprocess[source] => Standing::NotAsked,
                _ => Standing::Owned,
            },
            Cut::Grid { lattice, squares } => {
                let square = lattice.find(squares, x, y).map(|i| squares[i]);
                let reads = square.is_some_and(|square| {
                    touch(grown(lattice.cell_of(square).without_end(), reach), bounds)
                });
                if reads {
                    Standing::Owned
                } else {
                    Standing::Lost
                }
            }
            Cut::Query { queries, boxes } => {
                let boxes = boxes_of(queries, boxes);
                let mut asked = false;
                let owned = boxes.any([x, y, x, y], |index| {
                    let query = &queries[index as usize];
                    let holds = self.query_has(index, [x, y]);
                    asked |= holds;
                    holds && self.query_reads(query, bounds)
                });
                match (owned, asked) {
                    (true, _) => Standing::Owned,
                    (false, true) => Standing::Lost,
                    (false, false) => Standing::NotAsked,
                }
            }
        }
    }

    /// The queries before that of a chunk which its own meets, and which made a chunk too:
    /// what tells the core points of the chunk that one of them owns already (DM-32).
    /// `takes` says of the place of its chunk whether a query takes its points at all
    /// (D424). None for chunks that are not of queries.
    pub(crate) fn earlier(&self, chunk: &Chunk, takes: impl Fn(usize) -> bool) -> Earlier {
        let (Cut::Query { queries, boxes }, Some(query)) = (&self.cut, chunk.query()) else {
            return Earlier::default();
        };
        if self.area.is_some() {
            // No point is of two.
            return Earlier::default();
        }
        let boxes = boxes_of(queries, boxes);
        let meeting = boxes.all(chunk::reach_of(&query, 0.0)).into_iter();
        let earlier = meeting.map(|index| index as usize);
        let earlier = earlier.take_while(|&index| index < chunk.index());
        // The entries are in the order of the queries, and one without a source has none.
        let place = |index: &usize| {
            let of = |entry: &Entry| entry.index as usize;
            let place = self.entries.partition_point(|entry| of(entry) < *index);
            (self.entries.get(place).map(of) == Some(*index)).then_some(place)
        };
        let earlier = earlier.filter(|index| place(index).is_some_and(&takes));
        Earlier::new(earlier.map(|index| queries[index]).collect())
    }

    /// The place of the chunk of a query, `None` for one without; of its first piece when it
    /// was split, which a run with a `stop_if` does to none.
    fn place_of(&self, query: u32) -> Option<usize> {
        let place = self.entries.partition_point(|entry| entry.index < query);
        let is_there = self.entries.get(place)?.index == query;
        is_there.then_some(place)
    }

    /// Whether a query, by its number, owns a point at this place of a source of this box;
    /// `false` when the chunks are no queries.
    fn query_holds(&self, index: u32, [x, y]: [f64; 2], bounds: Edges) -> bool {
        let Cut::Query { queries, .. } = &self.cut else {
            return false;
        };
        let query = &queries[index as usize];
        self.query_has(index, [x, y]) && self.query_reads(query, bounds)
    }

    /// Whether a query, by its number, holds a place: in an area a rectangle has none that
    /// an earlier one has.
    fn query_has(&self, index: u32, [x, y]: [f64; 2]) -> bool {
        let Cut::Query { queries, .. } = &self.cut else {
            return false;
        };
        chunk::shape_of(&queries[index as usize]).contains(x, y)
            && self.area.as_ref().is_none_or(|area| {
                area.contains(x, y)
                    && !self
                        .claimed(index)
                        .iter()
                        .any(|b| b.xmin() <= x && x <= b.xmax() && b.ymin() <= y && y <= b.ymax())
            })
    }

    /// The rectangles before a query, by its number, that touch it, and so have the places
    /// that they share; none without an area.
    fn claimed(&self, index: u32) -> Vec<BoundingBox> {
        let (Cut::Query { queries, boxes }, Some(_)) = (&self.cut, &self.area) else {
            return Vec::new();
        };
        let around = chunk::reach_of(&queries[index as usize], 0.0);
        let touching = boxes_of(queries, boxes).all(around).into_iter();
        let earlier = touching.filter(|&i| i < index && self.place_of(i).is_some());
        let rectangle = |i: u32| match queries[i as usize] {
            Query::Rectangle(b) => Some(b),
            Query::Circle { .. } => None,
        };
        earlier.filter_map(rectangle).collect()
    }

    /// Whether the chunk of a query reads a source of this box.
    fn query_reads(&self, query: &Query, bounds: Edges) -> bool {
        let around = |by| chunk::reach_of(query, by);
        // The buffer makes the chunk, and its tolerance does not (DM-19).
        touch(around(self.buffer.reach()), bounds)
            && self.boxes.any(around(self.buffer.width()), |_| true)
    }

    /// The stem that names a chunk by grid or by query (DM-18): that of the
    /// first source that holds its centre, or else of the first that touches
    /// `around`, its box grown by the buffer.
    fn stem_at(&self, [x, y]: [f64; 2], around: Edges) -> &str {
        let first = self.boxes.first(grown([x, y, x, y], CENTRE));
        let first = first.or_else(|| self.boxes.first(around));
        first.map_or("", |i| &self.sources[i as usize].stem)
    }
}

#[cfg(test)]
mod tests;
