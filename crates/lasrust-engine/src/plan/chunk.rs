//! One chunk: its name, its regions, its sources, and the test of a point.

use std::f64::consts::PI;
use std::sync::Arc;

use lasrust_core::{BoundingBox, Scaling};
use lasrust_io::las::Region;

use super::boxes::{Edges, edges, grown, touch};
use super::owner::{Cell, Part, PointTest, Within, boxed};
use super::{Chunks, Cut, Entry};
use crate::pipeline::{Area, Query};

/// The core region of a chunk (4.4): what `summarise` takes its area from
/// (ST-3), and a raster its window (DM-30). Points outside it can be core
/// points of the chunk (DM-20, DM-21).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Core {
    /// A rectangle, which may have no width or no height.
    Rectangle(BoundingBox),
    /// The whole disc of a query, also when it crosses the box of the catalog
    /// (D23).
    Disc {
        /// X of its centre.
        x: f64,
        /// Y of its centre.
        y: f64,
        /// Its radius.
        radius: f64,
    },
    /// Nothing: the box of the query lies outside that of the catalog, and
    /// meets a source only through the buffer (DM-19).
    Empty,
}

impl Core {
    /// Its area.
    pub fn area(&self) -> f64 {
        match self {
            Self::Rectangle(b) => (b.xmax() - b.xmin()) * (b.ymax() - b.ymin()),
            Self::Disc { radius, .. } => PI * radius * radius,
            Self::Empty => 0.0,
        }
    }

    /// Its box; `None` when it is empty.
    pub fn bounds(&self) -> Option<BoundingBox> {
        match *self {
            Self::Rectangle(b) => Some(b),
            Self::Disc { x, y, radius } => box_of(&Query::Circle { x, y, radius }),
            Self::Empty => None,
        }
    }
}

/// Where the core points of a chunk lie in a source ([`Chunk::core_region`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CoreArea {
    /// Nowhere: the source only fills the buffer.
    Nowhere,
    /// Everywhere: the chunk owns every point of it.
    Everywhere,
    /// In this region, which can hold others too.
    Region(Region),
}

/// A source that a chunk reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkSource {
    /// Its place in the catalog.
    pub index: usize,
    /// Whether the chunk can own points of it that lie in its declared box, by
    /// the rule for points: a source whose box only touches an edge that belongs
    /// to the next chunk has none (DM-21). Else it is read for the buffer. The
    /// first source for which this holds gives the chunk its schema and scale
    /// (DM-9). Of a source read for the buffer, the chunk still
    /// owns the points outside the declared box that lie in its square or its
    /// query (DM-24): [`Chunk::test`] decides, not this.
    pub core: bool,
}

/// What a piece of a chunk that was split knows of it (EN-12).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    /// Its number among the pieces, from 0, from north to south and then from
    /// west to east.
    pub number: usize,
    /// The core region of the whole chunk, whose cells are all that its pieces
    /// write in a raster (DM-30).
    pub whole: BoundingBox,
}

/// See [`Chunk::share`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Share(Cell);

impl Share {
    /// Whether a point is in it.
    #[inline]
    pub(crate) fn holds(&self, x: f64, y: f64) -> bool {
        self.0.owns_of([x, y, x, y])
    }
}

/// The area that clips a chunk, and how far around it the chunk has all points.
#[derive(Clone, Debug)]
pub(crate) struct Clip {
    pub(crate) area: Arc<Area>,
    reach: f64,
}

impl Clip {
    /// The same for the points no farther than this from the area.
    pub(crate) fn with_reach(self, reach: f64) -> Self {
        Self { reach, ..self }
    }

    /// Whether no point of a disc was left out; it can say no though none was.
    pub(crate) fn holds(&self, centre: [f64; 2], radius: f64) -> bool {
        self.area.holds(centre, radius, self.reach)
    }

    /// The same of a box.
    pub(crate) fn holds_box(&self, [west, south, east, north]: [f64; 4]) -> bool {
        let centre = [f64::midpoint(west, east), f64::midpoint(south, north)];
        self.holds(centre, (east - centre[0]).hypot(north - centre[1]))
    }
}

/// A chunk of a run, or a piece of one that was split.
#[derive(Clone, Debug)]
pub struct Chunk {
    place: usize,
    index: usize,
    name: String,
    core: Core,
    /// The box of its query, for when the core region is empty.
    frame: BoundingBox,
    piece: Option<Piece>,
    sources: Vec<ChunkSource>,
    /// The only source whose points it owns: that of a chunk by file.
    own: Option<usize>,
    /// The query it is, or was cut from.
    query: Option<Query>,
    /// The square, or the piece.
    pub(super) cell: Cell,
    /// The core region grown by the buffer (DM-23).
    kept: Option<Region>,
    reach: f64,
    /// The area that clips its query, and the rectangles that have some of it before.
    within: Option<(Arc<Area>, Vec<BoundingBox>)>,
}

impl Chunk {
    /// Its place in the order of the chunks, from 0, which no other has: what
    /// orders the outputs (EN-30, EN-38).
    pub fn place(&self) -> usize {
        self.place
    }

    /// Its index as lasR counts chunks (EN-47): that of its source in the
    /// catalog, of its square among those that touch a source, or of its query
    /// in the reader. Sources that are `noprocess` and queries that meet no
    /// source leave gaps. The pieces of a chunk that was split have the index
    /// of the chunk; with the number of the piece ([`Chunk::piece`]), 0 for a
    /// chunk that is whole, it tells chunks apart whatever the split of others
    /// does, which the seed of a chunk goes by (EN-41).
    pub fn index(&self) -> usize {
        self.index
    }

    /// Its name (DM-17, DM-18, EN-12), which other chunks have too when
    /// sources have the same stem.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// How large it is: the core region, or what the area of the reader has of it (ST-41).
    pub fn area(&self) -> f64 {
        match (&self.within, self.core.bounds()) {
            (Some((area, _)), Some(core)) => area.within(edges(&core)),
            _ => self.core.area(),
        }
    }

    /// The area that clips it, when the reader has one.
    pub(crate) fn clip(&self) -> Option<Clip> {
        let area = self.within.as_ref();
        area.map(|(area, _)| Clip {
            area: Arc::clone(area),
            reach: self.reach,
        })
    }

    /// Its core region, which can be larger than what the area of the reader leaves of it.
    pub fn core(&self) -> Core {
        self.core
    }

    /// The box that gives the coordinates of its output names (EN-34) and that
    /// `outside_bbox` tests (EN-47): that of its core region, or that of its
    /// query, not clipped, when the core region is empty.
    pub fn frame(&self) -> BoundingBox {
        self.core.bounds().unwrap_or(self.frame)
    }

    /// The core region grown by the buffer (DM-23): beyond it no point is there but those
    /// of the only source of a chunk by file. `None` for a chunk without a core region.
    pub fn kept(&self) -> Option<Region> {
        self.kept
    }

    /// What it was cut from, when it is a piece.
    pub fn piece(&self) -> Option<Piece> {
        self.piece
    }

    /// Which of the points that the pieces of a query read are those of this piece and of
    /// no other: its own, and beyond the query those beyond its outer sides. `None` for a
    /// chunk that is whole, which has all that it reads.
    pub(crate) fn share(&self) -> Option<Share> {
        self.piece.map(|_| Share(self.cell))
    }

    /// Its query, as the reader has it, neither cut nor clipped: the whole one
    /// for a piece (DM-22, DM-29).
    pub fn query(&self) -> Option<Query> {
        self.query
    }

    /// The sources it reads, in reading order (FX-16): that of a chunk by file
    /// first, then the others in catalog order. The schema and the scale are
    /// those of the first that is not read for the buffer only
    /// ([`ChunkSource::core`]), or of the first when there is none, unless the
    /// run writes a merged file (DM-9, DM-14).
    pub fn sources(&self) -> &[ChunkSource] {
        &self.sources
    }

    /// Where the points lie that the chunk keeps of one of its sources, core
    /// and buffer, in the coordinates of that source: what the units to read
    /// are chosen by (DM-23). `None` is everywhere. A side that is an outer
    /// edge of what was cut lies beyond any point. The region can hold points
    /// that the chunk drops; the test decides. For a reader that takes no disc,
    /// see [`box_to_read`].
    pub fn region(&self, source: usize) -> Option<Region> {
        self.region_within(source, self.reach)
    }

    /// Where the points lie that the chunk owns of one of its sources: what
    /// tells the units read for the core region from those read for the buffer
    /// (EN-13). It lies in [`region`](Self::region).
    pub fn core_region(&self, source: usize) -> CoreArea {
        if self.own.is_some_and(|own| own != source) {
            return CoreArea::Nowhere;
        }
        let region = self.region_within(source, 0.0);
        region.map_or(CoreArea::Everywhere, CoreArea::Region)
    }

    /// The region of a source for a buffer of this width.
    fn region_within(&self, source: usize, reach: f64) -> Option<Region> {
        let everywhere = [f64::MIN, f64::MIN, f64::MAX, f64::MAX];
        let of_query = match self.query {
            Some(Query::Circle { x, y, radius }) if matches!(self.core, Core::Rectangle(_)) => {
                // The disc and the box that covers the catalog, both grown.
                let disc = Query::Circle { x, y, radius };
                return boxed(reach_of(&disc, reach)).map(Region::Rectangle);
            }
            Some(Query::Circle { x, y, radius }) => {
                let radius = radius + reach;
                return Some(Region::Circle { x, y, radius });
            }
            Some(Query::Rectangle(b)) => edges(&b),
            None => everywhere,
        };
        if let Some(own) = self.own {
            if own != source {
                return self.kept;
            }
            if self.cell == Cell::ALL {
                return None;
            }
        }
        boxed(grown(self.cell.within(of_query), reach)).map(Region::Rectangle)
    }

    /// The test of the points of one of its sources, whose X and Y have these
    /// scales and offsets: those of the file, or of an EPT dataset, not those
    /// of a tile that has its own (DM-16).
    pub fn test(&self, source: usize, scaling: [Scaling; 2]) -> PointTest {
        let kept = self.kept.as_ref();
        let kept = kept.map_or(Part::NONE, |region| Part::region(region, scaling));
        let of_shape = match (&self.query, self.own) {
            (Some(query), _) => Part::region(&shape_of(query), scaling),
            (None, Some(own)) if own != source => Part::NONE,
            (None, _) => Part::ALL,
        };
        PointTest {
            scaling,
            core: of_shape.of_cell(&self.cell, scaling),
            kept,
            within: self.within.as_ref().map(|(area, claimed)| Within {
                area: Arc::clone(area),
                claimed: claimed.clone(),
                reach: self.reach,
            }),
        }
    }

    /// Whether a point in this box can be one of the chunk, as far as its area says it:
    /// `[xmin, ymin, xmax, ymax]`.
    pub(crate) fn may_have(&self, of: [f64; 4]) -> bool {
        // The edges of a cube and the stored points are rounded.
        let largest = of.iter().fold(0.0_f64, |most, v| most.max(v.abs()));
        let by = self.reach + 1e-9 * largest;
        let area = self.within.as_ref();
        area.is_none_or(|(area, _)| area.touches(grown(of, by)))
    }
}

/// The region of a query (DM-22).
pub(super) fn shape_of(query: &Query) -> Region {
    match *query {
        Query::Circle { x, y, radius } => Region::Circle { x, y, radius },
        Query::Rectangle(b) => Region::Rectangle(b),
    }
}

/// The box of a query; `None` for a circle that is none.
pub(super) fn box_of(query: &Query) -> Option<BoundingBox> {
    match *query {
        Query::Circle { x, y, radius } => {
            let valid = x.is_finite() && y.is_finite() && radius.is_finite() && radius > 0.0;
            let around = grown([x, y, x, y], radius);
            boxed(around).filter(|_| valid)
        }
        Query::Rectangle(b) => Some(b),
    }
}

/// Edges that hold every point of a query grown by a buffer: its box, and for a
/// disc a little more, since the rounding of `x - radius` can put a point that
/// the test of the disc accepts outside the box.
pub(super) fn reach_of(query: &Query, by: f64) -> Edges {
    match *query {
        Query::Circle { x, y, radius } => around_disc(x, y, radius + by),
        Query::Rectangle(b) => grown(edges(&b), by),
    }
}

/// A box that holds every point that the test of a region accepts, for a reader
/// that takes a box and no disc, that of EPT: the corners of the square around
/// the circle, as computed, can leave out a point of its rim. `None`, for
/// everywhere, when a number of the circle is none.
pub fn box_to_read(region: &Region) -> Option<BoundingBox> {
    match *region {
        Region::Circle { x, y, radius } => boxed(around_disc(x, y, radius)),
        Region::Rectangle(b) => Some(b),
    }
}

fn around_disc(x: f64, y: f64, radius: f64) -> Edges {
    let rounding = 8.0 * f64::EPSILON * (x.abs().max(y.abs()) + radius);
    grown([x, y, x, y], radius + rounding)
}

/// The edges of what two rectangles share: a minimum is above its maximum when
/// they do not touch.
fn shared(a: Edges, b: Edges) -> Edges {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

/// The core region of a query (DM-19), and that region grown by the buffer.
fn of_query(query: &Query, area: Edges, catalog: Edges, reach: f64) -> (Core, Option<Region>) {
    let clipped = shared(area, catalog);
    let rectangle = || boxed(clipped).map_or(Core::Empty, Core::Rectangle);
    // What lies within the buffer of the query and of the catalog, also when
    // the two do not touch and the core region is empty.
    let around = || boxed(grown(clipped, reach)).map(Region::Rectangle);
    let Query::Circle { x, y, radius } = *query else {
        return (rectangle(), around());
    };
    let disc = Region::Circle {
        x,
        y,
        radius: radius + reach,
    };
    if clipped[0] > clipped[2] || clipped[1] > clipped[3] {
        return (Core::Empty, Some(disc));
    }
    // Strictly, as lasR tests it.
    let inside = |px: f64, py: f64| (x - px) * (x - px) + (y - py) * (y - py) < radius * radius;
    let [west, south, east, north] = clipped;
    let covers =
        inside(west, south) && inside(east, south) && inside(west, north) && inside(east, north);
    if covers {
        (rectangle(), around())
    } else {
        (Core::Disc { x, y, radius }, Some(disc))
    }
}

impl Chunks {
    /// The box that a merged raster of the run covers before it is aligned
    /// (DM-27): that of the catalog, or with queries that of the core regions of
    /// those whose box meets it, whether or not they make a chunk.
    pub(crate) fn raster_bounds(&self) -> BoundingBox {
        let Cut::Query { queries, .. } = &self.cut else {
            return self.catalog;
        };
        // As many as there are chunks of this kind, so below 2³².
        let regions = (0..queries.len()).filter_map(|i| self.core_of(i as u32).bounds());
        let around = regions.map(|b| edges(&b)).reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        });
        around.and_then(boxed).unwrap_or(self.catalog)
    }

    /// The box of the catalog.
    pub(crate) fn catalog(&self) -> &BoundingBox {
        &self.catalog
    }

    /// Whether each chunk has one file, all of it, and nothing of others: without a
    /// buffer (DM-25).
    pub(crate) fn by_file_alone(&self) -> bool {
        matches!(self.cut, Cut::File { .. }) && self.buffer.reach() <= 0.0
    }

    /// The boxes of the files that a chunk does not read although they may have points in
    /// its core region or less than `by` beside it: those beside its own when each has
    /// [one alone](Self::by_file_alone).
    pub(crate) fn unread(&self, chunk: &Chunk, by: f64) -> Vec<BoundingBox> {
        let own = chunk.own.filter(|_| self.by_file_alone());
        let (Some(own), Some(core)) = (own, chunk.core.bounds()) else {
            return Vec::new();
        };
        let near = self.boxes.all(grown(edges(&core), by)).into_iter();
        let others = near.map(|i| i as usize).filter(|&i| i != own);
        others.map(|i| self.sources[i].bounds).collect()
    }

    /// Whether the chunks are those of queries.
    pub(crate) fn by_query(&self) -> bool {
        matches!(self.cut, Cut::Query { .. })
    }

    /// The core region of the chunk of an index, before any split.
    pub(super) fn core_of(&self, index: u32) -> Core {
        let catalog = edges(&self.catalog);
        match &self.cut {
            Cut::File { .. } => Core::Rectangle(self.sources[index as usize].bounds),
            Cut::Grid { lattice, squares } => {
                let core = lattice.cell_of(squares[index as usize]).within(catalog);
                boxed(core).map_or(Core::Empty, Core::Rectangle)
            }
            Cut::Query { queries, .. } => {
                let query = &queries[index as usize];
                box_of(query).map_or(Core::Empty, |b| of_query(query, edges(&b), catalog, 0.0).0)
            }
        }
    }

    /// The sources that a chunk reads, before any split, in reading order.
    pub(super) fn sources_of(&self, index: u32) -> Vec<ChunkSource> {
        let reach = self.buffer.reach();
        let list = |around: Edges, core: &dyn Fn(Edges) -> bool| -> Vec<ChunkSource> {
            let all = self.boxes.all(around).into_iter();
            all.map(|i| ChunkSource {
                index: i as usize,
                core: core(edges(&self.sources[i as usize].bounds)),
            })
            .collect()
        };
        match &self.cut {
            Cut::File { .. } => {
                let own = index as usize;
                let mut sources = vec![ChunkSource {
                    index: own,
                    core: true,
                }];
                // DM-25: without a buffer, no other source.
                if reach > 0.0 {
                    let others = list(grown(edges(&self.sources[own].bounds), reach), &|_| false);
                    sources.extend(others.into_iter().filter(|s| s.index != own));
                }
                sources
            }
            Cut::Grid { lattice, squares } => {
                let cell = lattice.cell_of(squares[index as usize]);
                list(grown(cell.without_end(), reach), &|source| {
                    cell.owns_of(source)
                })
            }
            Cut::Query { queries, .. } => {
                let query = &queries[index as usize];
                let shape = shape_of(query);
                list(
                    reach_of(query, reach),
                    &|[west, south, east, north]| match shape {
                        Region::Rectangle(area) => touch(edges(&area), [west, south, east, north]),
                        // The nearest point of the box of the source.
                        Region::Circle { x, y, .. } => {
                            shape.contains(x.max(west).min(east), y.max(south).min(north))
                        }
                    },
                )
            }
        }
    }

    /// Describes a chunk.
    pub(super) fn describe(&self, place: usize, entry: &Entry) -> Chunk {
        let reach = self.buffer_at(entry.piece.is_some()).reach();
        let index = entry.index as usize;
        let around = |core: Core| {
            let area = edges(&core.bounds()?);
            boxed(grown(area, reach)).map(Region::Rectangle)
        };
        let core = self.core_of(entry.index);
        let mut chunk = Chunk {
            place,
            index,
            name: String::new(),
            core,
            frame: self.catalog,
            piece: None,
            sources: self.sources_of(entry.index),
            own: None,
            query: None,
            cell: Cell::ALL,
            kept: None,
            reach,
            within: None,
        };
        match &self.cut {
            Cut::File { .. } => {
                chunk.name.clone_from(&self.sources[index].stem);
                chunk.own = Some(index);
                chunk.kept = around(core);
            }
            Cut::Grid { lattice, squares } => {
                let square = squares[index];
                let area = lattice.edges_of(square);
                // Halves are added, since the sum of two edges may overflow;
                // the result is that of lasR.
                let centre = [0, 1].map(|axis| area[axis] / 2.0 + area[axis + 2] / 2.0);
                let near = grown(area, self.buffer.width());
                chunk.name = format!("{}_{index}", self.stem_at(centre, near));
                chunk.cell = lattice.cell_of(square);
                chunk.kept = around(core);
            }
            Cut::Query { queries, .. } => {
                let query = queries[index];
                chunk.query = Some(query);
                let claimed = || self.claimed(entry.index);
                chunk.within = self.area.as_ref().map(|area| (Arc::clone(area), claimed()));
                if let Some(area) = box_of(&query) {
                    let centre = match query {
                        Query::Circle { x, y, .. } => [x, y],
                        Query::Rectangle(_) => {
                            let area = edges(&area);
                            [0, 1].map(|axis| area[axis] / 2.0 + area[axis + 2] / 2.0)
                        }
                    };
                    let near = reach_of(&query, self.buffer.width());
                    chunk.name = format!("{}_{index}", self.stem_at(centre, near));
                    chunk.frame = area;
                    let area = edges(&area);
                    chunk.kept = of_query(&query, area, edges(&self.catalog), reach).1;
                }
            }
        }
        // Only a chunk whose core region is a rectangle is split.
        let piece = entry.piece.map(|i| self.pieces[i as usize]);
        if let (Some(piece), Core::Rectangle(whole)) = (piece, core) {
            let number = piece.number as usize;
            chunk.name = format!("{}_{number}", chunk.name);
            chunk.piece = Some(Piece { number, whole });
            chunk.cell = piece.cell;
            let within = boxed(piece.cell.within(edges(&whole)));
            chunk.core = within.map_or(Core::Empty, Core::Rectangle);
            chunk.kept = around(chunk.core);
            // Of its own source the piece of a file owns what lies in the box and
            // beyond; the piece of a query only what the query holds.
            if let Some(Query::Rectangle(area)) = chunk.query {
                for source in &mut chunk.sources {
                    let held = shared(edges(&area), edges(&self.sources[source.index].bounds));
                    source.core &= piece.cell.owns_of(held);
                }
            }
            // By file, the neighbours that the piece does not reach have none
            // of its points. A query keeps every source: it owns their points
            // outside their declared boxes, and the pieces must own them too.
            if let (Some(own), Some(within)) = (chunk.own, within) {
                let near = grown(edges(&within), reach);
                let touches = |i: usize| touch(near, edges(&self.sources[i].bounds));
                let of_piece = |s: &ChunkSource| s.index == own || touches(s.index);
                chunk.sources.retain(of_piece);
            }
        }
        chunk
    }
}
