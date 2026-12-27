//! What a chunk reads of one source: its read units, chosen by the region of the
//! chunk (EN-13, IO-34, IO-48, IO-49).

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use lasrust_core::{BoundingBox, Scaling, Schema};
use lasrust_io::copc::{CopcFile, MissingPages, Node, Query, VoxelKey};
use lasrust_io::ept::{EptDataset, EptKey, EptNode, EptQuery};
use lasrust_io::las::{
    CandidateRead, Candidates, LasFile, LaxIndex, MAX_READ, Region, Selected, Selection, Unit,
};
use lasrust_io::{ByteSources, Catalog, Error, Location, SourceKind, Warning};

use super::boxes::PieceBoxes;
use super::error::{ReadError, ReadWarning};
use super::pieces::{FilePiece, pieces};
use super::share::{Density, Edges, common, edges, footprint, share};
use crate::plan::{Chunk, CoreArea, box_to_read};

/// By how much the points kept of a plain file read partly are taken for more
/// than its area says (EN-13): points are not spread evenly.
const UNEVEN: f64 = 1.5;

/// The points of a batch of a file that is read through a
/// [`UnitCursor`](lasrust_io::las::UnitCursor), by which its memory is estimated.
pub const BATCH_POINTS: u64 = MAX_READ;

/// A source opened to plan what is read of it, and to read it. A run keeps one
/// for a source as long as a chunk that is not done reads it: what a COPC file
/// has learned of its nodes (D161), and where the points of the pieces of a plain
/// file lie (IO-49), go with it.
#[derive(Debug)]
pub struct OpenSource<'c> {
    location: &'c Location,
    /// The box that the catalog declares for it.
    bounds: Edges,
    reader: Reader<'c>,
    depth: Option<u32>,
    allow_missing: bool,
}

/// What reads the points of a source.
#[derive(Debug)]
pub enum Reader<'c> {
    /// A LAS or LAZ file, or a COPC file whose hierarchy cannot be used.
    Plain(Box<Plain>),
    /// A COPC file, its hierarchy loaded.
    Copc(Box<CopcFile>),
    /// An EPT dataset, which the catalog holds.
    Ept(&'c EptDataset),
}

/// A plain file.
#[derive(Debug)]
pub struct Plain {
    file: Arc<LasFile>,
    /// Its pieces, one list for every chunk.
    pieces: Arc<[FilePiece]>,
    /// Whether one of them is made of several chunks.
    joined: bool,
    /// The index in the `.lax` file beside it, when it can be used (IO-48).
    lax: Option<LaxIndex>,
    /// Where the points of its pieces lie, as far as is known (IO-49).
    boxes: PieceBoxes,
}

impl Plain {
    /// `with_index` says whether the `.lax` file beside it is looked for. What
    /// was tolerated of that comes too.
    fn new(file: LasFile, with_index: bool) -> Result<(Self, Option<Warning>), Error> {
        let [x, y, _] = file.schema().coordinates();
        let pieces = pieces(&file)?;
        let (lax, warning) = if with_index {
            file.lax_index()
        } else {
            (None, None)
        };
        let plain = Self {
            boxes: PieceBoxes::new([x, y], Arc::clone(&pieces)),
            file: Arc::new(file),
            joined: pieces.iter().any(FilePiece::is_several),
            pieces,
            lax,
        };
        Ok((plain, warning))
    }

    /// The file.
    pub fn file(&self) -> &Arc<LasFile> {
        &self.file
    }

    /// Its pieces, in file order.
    pub fn pieces(&self) -> &[FilePiece] {
        &self.pieces
    }

    /// The piece that a unit of an index is of: that chunk of a LAZ file, or
    /// those records of an uncompressed one.
    pub(super) fn piece_of(&self, unit: &Unit) -> FilePiece {
        let found = self.boxes.find(&unit.records());
        found.map_or_else(|| FilePiece::of_records(unit), |(_, piece)| piece.clone())
    }

    /// Its index, when it has one that is used.
    pub fn lax(&self) -> Option<&LaxIndex> {
        self.lax.as_ref()
    }

    /// The boxes of its pieces, for who decodes one to add to and for who is
    /// about to decode one to ask ([`PieceBoxes`]).
    pub fn boxes(&self) -> &PieceBoxes {
        &self.boxes
    }
}

/// A read unit of a source, as its reader takes it.
#[derive(Clone, Debug)]
pub enum ReadUnit {
    /// A piece of a plain file: a chunk of a LAZ file, or small ones that follow
    /// one another; the whole of one without a usable chunk table
    /// ([`FilePiece::is_sequential`]), to be read through a cursor (IO-29); or
    /// up to a million records of an uncompressed file. Where the chunk has
    /// [`candidates`](SourceUnits::candidates), its points are to be checked
    /// against them.
    Piece(FilePiece),
    /// The candidates of an index in a piece, or in an interval of an
    /// uncompressed file (IO-48). They are of the
    /// [`candidates`](SourceUnits::candidates) of the chunk.
    Candidates {
        /// Which records.
        read: CandidateRead,
        /// The piece that they are of.
        piece: FilePiece,
    },
    /// A node of a COPC file.
    Node(Node),
    /// A tile of an EPT dataset.
    Tile(EptNode),
}

/// What tells a unit from the others of its source: two chunks that have the
/// same one read the same bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnitId {
    /// Records of a plain file, by the first one and the one after the last.
    Records(u64, u64),
    /// A node of a COPC file.
    Node(VoxelKey),
    /// A tile of an EPT dataset.
    Tile(EptKey),
}

impl ReadUnit {
    /// What tells it from the others of its source.
    pub fn id(&self) -> UnitId {
        let of = |records: Range<u64>| UnitId::Records(records.start, records.end);
        match self {
            Self::Piece(piece) => of(piece.records()),
            Self::Candidates { piece, .. } => of(piece.records()),
            Self::Node(node) => UnitId::Node(node.key()),
            Self::Tile(node) => UnitId::Tile(node.key()),
        }
    }

    /// The points that are decoded to read it: those that the file or the
    /// hierarchy counts in it, of a LAZ chunk with candidates up to the last of
    /// them.
    pub fn points(&self) -> u64 {
        match self {
            Self::Piece(piece) => piece.points(),
            Self::Candidates { read, .. } => {
                let start = read.unit().records().start;
                read.records().last().map_or(0, |last| last.end - start)
            }
            Self::Node(node) => node.point_count(),
            Self::Tile(node) => node.points(),
        }
    }

    /// Its bytes in its file; `None` for a tile, which is a file.
    pub fn range(&self) -> Option<Range<u64>> {
        match self {
            Self::Piece(piece) => Some(piece.bytes()),
            Self::Candidates { piece, .. } => Some(piece.bytes()),
            Self::Node(node) => Some(node.bytes()),
            Self::Tile(_) => None,
        }
    }
}

/// A unit that a chunk reads.
#[derive(Clone, Debug)]
pub struct ChunkUnit {
    /// The unit.
    pub unit: ReadUnit,
    /// Whether it may hold core points of the chunk, by its place. Else it is
    /// read for the buffer.
    pub core: bool,
    /// The bytes to fetch: exact, but for a tile, whose length is estimated
    /// from those opened so far (IO-42).
    pub bytes: u64,
}

/// Where the points of a source lie, as it says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Extent {
    /// The box that it declares; of an octree, the part of it in its root.
    pub(crate) declared: Edges,
    pub(crate) points: u64,
    pub(crate) is_octree: bool,
}

/// What a chunk reads of a source: points, bytes, and how much of it (EN-13).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Estimate {
    /// The points to decode: the count of every unit, which is exact when the
    /// source has an octree.
    pub decoded: u64,
    /// The points that the chunk keeps, core and buffer: the count of each unit
    /// by the share of its box in the region. Of a plain file read partly, that
    /// of the file, times 1.5, and no more than are decoded.
    pub kept: f64,
    /// The bytes to fetch.
    pub bytes: u64,
    /// The most points of a unit that are decoded at once: all of them, or a
    /// batch of a file that a cursor reads (IO-29).
    pub largest_points: u64,
    /// The most bytes of a unit that are held while it is decoded: all of them,
    /// or those that a cursor holds.
    pub largest_bytes: u64,
}

impl Estimate {
    fn add(&mut self, points: u64, bytes: u64, share: f64) {
        self.add_held(points, bytes, [points, bytes]);
        self.kept += points as f64 * share;
    }

    /// Adds a unit of which so many points and bytes are held at once.
    fn add_held(&mut self, points: u64, bytes: u64, held: [u64; 2]) {
        self.decoded = self.decoded.saturating_add(points);
        self.bytes = self.bytes.saturating_add(bytes);
        self.largest_points = self.largest_points.max(held[0]);
        self.largest_bytes = self.largest_bytes.max(held[1]);
    }

    /// Of two sources of a chunk together.
    pub(super) fn with(self, other: Self) -> Self {
        Self {
            decoded: self.decoded.saturating_add(other.decoded),
            kept: self.kept + other.kept,
            bytes: self.bytes.saturating_add(other.bytes),
            largest_points: self.largest_points.max(other.largest_points),
            largest_bytes: self.largest_bytes.max(other.largest_bytes),
        }
    }
}

/// The units that a chunk reads of a source, in reading order (FX-16): the
/// records of a file, the nodes of an octree.
#[derive(Clone, Debug, Default)]
pub struct SourceUnits {
    /// The units.
    pub units: Vec<ChunkUnit>,
    /// The candidates that the index of a file gave, by which the points of its
    /// units are checked, or an index of other points loses some:
    /// `LasFile::read_candidates` does it for [`ReadUnit::Candidates`], and
    /// `LasFile::check_candidates` is to be called with the records and the
    /// points of each [`ReadUnit::Piece`], decoded whole. Every chunk does so
    /// with its own candidates, also for a piece that was decoded for another.
    pub candidates: Option<Candidates>,
    /// What they come to.
    pub estimate: Estimate,
}

/// The coordinates of a file as they are, and nothing else: what the units are
/// chosen for (D136).
fn as_stored(file: &LasFile) -> Selected {
    file.select(&Selection::of(<[&str; 0]>::default()))
}

/// Whether a COPC file is to be read as the LAZ file it is after this error
/// (D84, D87): a local one, whose hierarchy is damaged or too large.
fn reads_as_laz(error: &Error, location: &Location) -> bool {
    let of_hierarchy = matches!(
        error,
        Error::CopcHierarchy { .. } | Error::CopcTooLarge { .. }
    );
    of_hierarchy && !location.is_remote()
}

impl<'c> OpenSource<'c> {
    /// Opens the source at `index` of a catalog, which is filled by it, and gives
    /// what was tolerated. The hierarchy of a COPC file is loaded, and the chunk
    /// table of a LAZ file; of an EPT dataset nothing is read. On a thread of the
    /// computation pool a remote source must not be opened (EN-19).
    ///
    /// `depth` is the limit of the reader (IO-35). With `allow_missing` a page
    /// of a COPC hierarchy may be missing (IO-17); what a dataset does was said
    /// when it was opened.
    ///
    /// # Errors
    ///
    /// Those of the readers. A remote COPC file whose hierarchy cannot be used
    /// (D84), and a depth limit for a source that has no octree, a local one of
    /// these included.
    pub fn open(
        catalog: &'c Catalog,
        index: usize,
        sources: &ByteSources,
        depth: Option<u32>,
        allow_missing: bool,
    ) -> Result<(Self, Vec<ReadWarning>), ReadError> {
        let source = &catalog.sources()[index];
        let location = source.location();
        let mut warnings = Vec::new();
        let reader = if let Some(dataset) = source.ept() {
            Reader::Ept(dataset)
        } else {
            let file = catalog.open(index, sources)?;
            if source.kind() == Some(SourceKind::Copc) {
                // Every page is loaded, whatever is asked for, and no node is
                // left out by its cube.
                let load = |file: CopcFile| {
                    let query = Query {
                        region: None,
                        depth: Some(0),
                    };
                    let selected = as_stored(file.las());
                    if allow_missing {
                        file.nodes_but_missing(&query, &selected)?;
                    } else {
                        file.nodes(&query, &selected)?;
                    }
                    Ok(file)
                };
                // To read it another way without opening it again.
                let (bytes, header) = (Arc::clone(file.source()), file.file_header());
                match CopcFile::new(file).and_then(load) {
                    Ok(file) => Reader::Copc(Box::new(file)),
                    Err(error) if reads_as_laz(&error, location) => {
                        warnings.push(ReadWarning::HierarchyNotUsed(error.to_string()));
                        // lasR does not use the index of such a file.
                        let file = LasFile::from_header(bytes, &header)?;
                        Reader::Plain(Box::new(Plain::new(file, false)?.0))
                    }
                    Err(error) => return Err(error.into()),
                }
            } else {
                let (plain, warning) = Plain::new(file, true)?;
                warnings.extend(warning.map(ReadWarning::Source));
                Reader::Plain(Box::new(plain))
            }
        };
        if depth.is_some() && matches!(reader, Reader::Plain(_)) {
            return Err(ReadError::DepthLimit(location.to_string()));
        }
        let open = Self {
            location,
            bounds: edges(&source.bounds()),
            reader,
            depth,
            allow_missing,
        };
        Ok((open, warnings))
    }

    /// The pages of the hierarchy that were left out, and the points of the header
    /// that no page lists, of a COPC file (IO-17).
    pub(super) fn missing(&self) -> Option<(MissingPages, u64)> {
        let Reader::Copc(file) = &self.reader else {
            return None;
        };
        Some(file.missing()).filter(|(pages, _)| pages.count() > 0)
    }

    /// What reads its points.
    pub fn reader(&self) -> &Reader<'c> {
        &self.reader
    }

    /// Where it is.
    pub fn location(&self) -> &'c Location {
        self.location
    }

    /// The schema of its points.
    pub fn schema(&self) -> &Schema {
        match &self.reader {
            Reader::Plain(plain) => plain.file.schema(),
            Reader::Copc(file) => file.las().schema(),
            Reader::Ept(dataset) => dataset.schema(),
        }
    }

    /// The square that the root of its octree covers in the plane; `None` for
    /// a plain file.
    pub(super) fn octree(&self) -> Option<BoundingBox> {
        let cube = match &self.reader {
            Reader::Plain(_) => return None,
            Reader::Copc(file) => file.info().cube(VoxelKey::ROOT),
            Reader::Ept(dataset) => dataset.info().cube(),
        };
        BoundingBox::new(cube[0], cube[1], cube[3], cube[4]).ok()
    }

    /// The points of its nodes in a rectangle.
    pub(super) fn points_within(&self, density: &Density, area: &BoundingBox) -> f64 {
        match &self.reader {
            Reader::Plain(_) => 0.0,
            Reader::Copc(file) => {
                let cube = |depth, x, y| file.info().cube(VoxelKey { depth, x, y, z: 0 });
                density.within(area, cube, self.bounds)
            }
            Reader::Ept(dataset) => {
                let root = dataset.info().cube();
                let cube = |depth, x, y| {
                    let key = EptKey::new(depth, x, y, 0).unwrap_or(EptKey::ROOT);
                    key.cube(root)
                };
                density.within(area, cube, self.bounds)
            }
        }
    }

    /// The nodes of a COPC file in a region, everywhere for `None`, in the order
    /// of their keys (FX-16).
    pub(super) fn nodes(
        &self,
        file: &CopcFile,
        region: Option<Region>,
    ) -> Result<Vec<Node>, Error> {
        let query = Query {
            region,
            depth: self.depth,
        };
        self.nodes_of(file, &query)
    }

    /// The nodes that a query needs, in the order of their keys.
    pub(super) fn nodes_of(&self, file: &CopcFile, query: &Query) -> Result<Vec<Node>, Error> {
        let selected = as_stored(file.las());
        let mut nodes = if self.allow_missing {
            file.nodes_but_missing(query, &selected)?.0
        } else {
            file.nodes(query, &selected)?
        };
        // Which come in the order of the file.
        nodes.sort_unstable_by_key(Node::key);
        Ok(nodes)
    }

    /// The tiles of a dataset in a region, everywhere for `None`.
    pub(super) fn tiles(
        &self,
        dataset: &EptDataset,
        sources: &ByteSources,
        region: Option<&Region>,
    ) -> Result<Vec<EptNode>, Error> {
        let query = EptQuery {
            region: region.and_then(box_to_read),
            depth: self.depth,
        };
        dataset.nodes(sources, &query)
    }

    /// The units that a chunk reads of this source, its place in the catalog
    /// being `index`. They hold every point of [`Chunk::region`], and others,
    /// which the test of the chunk drops.
    ///
    /// Of a plain file without index, the pieces that are known to lie beside
    /// the region are left out (IO-49). Of a remote dataset, the pages of the
    /// hierarchy that the region reaches are read, those that were not (EN-14).
    ///
    /// This is a question to the hierarchy of an octree: a chunk that leaves
    /// nodes out relies on their cubes from then on, for the whole run (D132,
    /// D161). It is asked for a chunk that the run reads, and for no other.
    ///
    /// # Errors
    ///
    /// Those of the readers.
    pub fn units(
        &self,
        sources: &ByteSources,
        chunk: &Chunk,
        index: usize,
    ) -> Result<SourceUnits, Error> {
        let region = chunk.region(index);
        let core = chunk.core_region(index);
        // Whether the core region is asked for apart.
        let part = match core {
            CoreArea::Region(core) => (region != Some(core)).then_some(core),
            _ => None,
        };
        let all_core = part.is_none() && core != CoreArea::Nowhere;
        let mut out = SourceUnits::default();
        match &self.reader {
            Reader::Plain(plain) => self.plain_units(plain, region, part, all_core, &mut out)?,
            Reader::Copc(file) => {
                let of_core: Option<HashSet<VoxelKey>> = match part {
                    Some(core) => {
                        let nodes = self.nodes(file, Some(core))?;
                        Some(nodes.iter().map(Node::key).collect())
                    }
                    None => None,
                };
                for node in self.nodes(file, region)? {
                    let cube = node.cube();
                    if !chunk.may_have([cube[0], cube[1], cube[3], cube[4]]) {
                        continue;
                    }
                    let bytes = node.bytes();
                    let bytes = bytes.end - bytes.start;
                    let share = share(footprint(node.cube(), self.bounds), region.as_ref());
                    out.estimate.add(node.point_count(), bytes, share);
                    let core = of_core
                        .as_ref()
                        .map_or(all_core, |c| c.contains(&node.key()));
                    out.units.push(ChunkUnit {
                        unit: ReadUnit::Node(node),
                        core,
                        bytes,
                    });
                }
            }
            Reader::Ept(dataset) => {
                let of_core: Option<HashSet<EptKey>> = match part {
                    Some(core) => {
                        let nodes = self.tiles(dataset, sources, Some(&core))?;
                        Some(nodes.iter().map(EptNode::key).collect())
                    }
                    None => None,
                };
                let cube = dataset.info().cube();
                for node in self.tiles(dataset, sources, region.as_ref())? {
                    let of = node.key().cube(cube);
                    if !chunk.may_have([of[0], of[1], of[3], of[4]]) {
                        continue;
                    }
                    let bytes = dataset.estimated_bytes(&node);
                    let of = footprint(node.key().cube(cube), self.bounds);
                    out.estimate
                        .add(node.points(), bytes, share(of, region.as_ref()));
                    let core = of_core
                        .as_ref()
                        .map_or(all_core, |c| c.contains(&node.key()));
                    out.units.push(ChunkUnit {
                        unit: ReadUnit::Tile(node),
                        core,
                        bytes,
                    });
                }
            }
        }
        Ok(out)
    }

    /// The box that it declares, and its points.
    pub(crate) fn extent(&self) -> Extent {
        let (points, is_octree) = match &self.reader {
            Reader::Plain(plain) => (plain.file.point_count(), false),
            Reader::Copc(file) => (file.las().point_count(), true),
            Reader::Ept(dataset) => (dataset.info().point_count().unwrap_or(u64::MAX), true),
        };
        let declared = self.octree().map_or(self.bounds, |root| {
            common(edges(&root), self.bounds).unwrap_or(self.bounds)
        });
        Extent {
            declared,
            points,
            is_octree,
        }
    }

    /// The share of its points that lie in a region, `None` for everywhere, by the
    /// box that it declares: from 0 to 1.
    pub(crate) fn share_in(&self, region: Option<&Region>) -> f64 {
        share(self.bounds, region)
    }

    /// The points that a chunk keeps of this source, by the boxes of its pieces;
    /// `None` as long as one of them is not known, and for a source that has an
    /// octree or an index. It waits for nothing.
    pub(crate) fn kept_by_boxes(&self, chunk: &Chunk, index: usize) -> Option<f64> {
        let Reader::Plain(plain) = &self.reader else {
            return None;
        };
        let region = chunk.region(index);
        if plain.lax.is_some() || plain.boxes.known() < plain.pieces.len() {
            return None;
        }
        let of_piece = |(at, piece): (usize, &FilePiece)| {
            let share = share(plain.boxes.known_box(at)?, region.as_ref()) * UNEVEN;
            Some(piece.points() as f64 * share.min(1.0))
        };
        plain.boxes.holding(region.as_ref()).map(of_piece).sum()
    }

    fn plain_units(
        &self,
        plain: &Plain,
        region: Option<Region>,
        part: Option<Region>,
        all_core: bool,
        out: &mut SourceUnits,
    ) -> Result<(), Error> {
        let file = &plain.file;
        let coordinates = file.schema().coordinates();
        let points = file.point_count();
        let by_area = kept_of_plain(self.bounds, points, region.as_ref(), coordinates);
        let mut push = |unit: ReadUnit, core: bool, estimate: &mut Estimate| {
            let bytes = unit.range().map_or(0, |r| r.end.saturating_sub(r.start));
            let points = unit.points();
            let held = match &unit {
                ReadUnit::Piece(piece) if piece.is_sequential() => held(file, piece)?,
                _ => [points, bytes],
            };
            estimate.add_held(points, bytes, held);
            out.units.push(ChunkUnit { unit, core, bytes });
            Ok::<_, Error>(())
        };
        // What an index says of the region, and of the core region.
        let indexed = plain.lax.as_ref().zip(region).map(|(lax, region)| {
            let selected = as_stored(file);
            let of = |region: &Region| file.candidates(lax, region, &selected);
            (of(&region), part.as_ref().map(of), selected)
        });
        if !plain.joined
            && let Some((candidates, of_core, selected)) = indexed
        {
            for read in file.candidate_reads(&candidates, &selected)? {
                let core = of_core.as_ref().map_or(all_core, |core| {
                    read.records().iter().any(|r| meets(core.intervals(), r))
                });
                let piece = plain.piece_of(read.unit());
                push(
                    ReadUnit::Candidates { read, piece },
                    core,
                    &mut out.estimate,
                )?;
            }
            out.estimate.kept = by_area.min(candidates.records() as f64);
            out.candidates = Some(candidates);
            return Ok(());
        }
        // Of chunks taken together an index says which pieces to decode. They are
        // decoded whole, as those that other chunks need too. The boxes that
        // others learned leave out none of them: whether a point is missing where
        // the index has one must not depend on which chunk came first (EN-40).
        let in_index = |of: Option<&Candidates>, piece: &FilePiece| {
            of.is_none_or(|of| meets(of.intervals(), &piece.records()))
        };
        let (candidates, of_core) = match indexed {
            Some((candidates, of_core, _)) => (Some(candidates), of_core),
            None => (None, None),
        };
        // By the boxes of the pieces, once each is known.
        let mut by_boxes = Some(0.0);
        let near = region.as_ref().filter(|_| candidates.is_none());
        for (at, piece) in plain.boxes.holding(near) {
            if !in_index(candidates.as_ref(), piece) {
                continue;
            }
            let core = part.map_or(all_core, |core| {
                in_index(of_core.as_ref(), piece)
                    && (of_core.is_some() || plain.boxes.may_hold_at(at, Some(&core)))
            });
            by_boxes = by_boxes.zip(plain.boxes.known_box(at)).map(|(sum, found)| {
                let share = share(found, region.as_ref()) * UNEVEN;
                sum + piece.points() as f64 * share.min(1.0)
            });
            push(ReadUnit::Piece(piece.clone()), core, &mut out.estimate)?;
        }
        let mut kept = by_boxes.unwrap_or(by_area);
        if let Some(candidates) = &candidates {
            kept = kept.min(candidates.records() as f64);
        }
        out.estimate.kept = kept.min(out.estimate.decoded as f64);
        out.candidates = candidates;
        Ok(())
    }
}

/// The points and the bytes that are held at once of a file that a cursor reads
/// (IO-29, D44): a batch, and 16 MiB or, where a chunk is decoded whole, one
/// chunk. How long that is no table says: twice the mean of the file.
fn held(file: &LasFile, piece: &FilePiece) -> Result<[u64; 2], Error> {
    const OF_CURSOR: u64 = 16 << 20;
    let (points, bytes) = (piece.points(), piece.bytes());
    let bytes = bytes.end.saturating_sub(bytes.start);
    let mut held = OF_CURSOR;
    if file.header().point_format().is_extended()
        && let Some(chunk) = piece.units(file)?.first().and_then(Unit::points_per_chunk)
    {
        let share = chunk as f64 / points.max(1) as f64;
        // Saturates.
        held = held.max((2.0 * share * bytes as f64).ceil() as u64);
    }
    Ok([points.min(BATCH_POINTS), bytes.min(held)])
}

/// The points that a chunk keeps of a plain file (EN-13): all of them, or by
/// the share of the box in the region and [`UNEVEN`]. All of them too when the
/// box is wider than the coordinates of the file can be: it says nothing.
pub(super) fn kept_of_plain(
    bounds: Edges,
    points: u64,
    region: Option<&Region>,
    [x, y, _]: [Scaling; 3],
) -> f64 {
    let points = points as f64;
    let is_wider = [x, y].into_iter().enumerate().any(|(axis, scaling)| {
        let [a, b] = [i32::MIN, i32::MAX].map(|v| scaling.coordinate(v));
        let width = bounds[axis + 2] - bounds[axis];
        width.is_nan() || width > (b - a).abs()
    });
    match region {
        Some(region) if !is_wider => (points * share(bounds, Some(region)) * UNEVEN).min(points),
        _ => points,
    }
}

/// Whether ordered ranges, none of which overlaps another, share a record with
/// another range.
fn meets(ranges: &[Range<u64>], other: &Range<u64>) -> bool {
    let at = ranges.partition_point(|r| r.end <= other.start);
    ranges.get(at).is_some_and(|r| r.start < other.end)
}

/// A source shared by the threads that read it.
pub type SharedSource<'c> = Arc<OpenSource<'c>>;
