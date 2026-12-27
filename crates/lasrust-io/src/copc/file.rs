//! A COPC file opened on a byte source, the nodes a query needs, and their
//! points (IO-33 to IO-36).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lasrust_core::attribute::Scaling;
use lasrust_core::cloud::PointCloud;
use lasrust_core::grid::BoundingBox;

use super::hierarchy::{Fault, Index, Limits, Node, Tree, VoxelKey};
use super::info::{CopcInfo, beyond_cube};
use crate::batch::{Batch, BatchRead, ReadKind};
use crate::error::Error;
use crate::las::coordinates::offsets_rounding;
use crate::las::{LasFile, Region, Selected};
use crate::source::{ByteSource, forget_metadata_range};
use crate::warning::{Warning, WarningKind};

/// What is asked of a COPC file: a region of the plane, all of it when
/// `None`, and the deepest level to read, every level when `None` (IO-35).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Query {
    /// The region, grown by the buffer of the chunk.
    pub region: Option<Region>,
    /// The depth limit: the nodes at this depth are read, those below are
    /// not.
    pub depth: Option<u32>,
}

/// A page of the hierarchy that could not be read (IO-17). How many nodes and
/// points it lists is not known: its parent holds only a pointer to it.
#[derive(Debug)]
pub struct MissingPage {
    /// The node whose page it is, and below which nothing is known.
    pub key: VoxelKey,
    /// Its bytes in the file.
    pub bytes: Range<u64>,
    /// Why it could not be read.
    pub error: Error,
}

/// The most missing pages of a file that are kept with their error (D147): a
/// hierarchy can name millions that a server does not give.
pub const MAX_PAGES_NAMED: usize = 1000;

/// The pages of a hierarchy that could not be read, all or those that a query
/// needs.
#[derive(Clone, Debug, Default)]
pub struct MissingPages {
    /// Those among the first [`MAX_PAGES_NAMED`] of the file, by key.
    pub named: Vec<Arc<MissingPage>>,
    /// How many there are beside those: a report that does not give this
    /// number says too little.
    pub others: u64,
}

impl MissingPages {
    /// How many pages are missing.
    pub fn count(&self) -> u64 {
        self.named.len() as u64 + self.others
    }
}

/// The missing pages while the hierarchy is read, and of a file.
#[derive(Debug, Default)]
struct Missing {
    /// All of them.
    keys: BTreeSet<VoxelKey>,
    /// The first of them, whatever the order they came in.
    named: BTreeMap<VoxelKey, Arc<MissingPage>>,
}

impl Missing {
    fn insert(&mut self, page: MissingPage) {
        self.keys.insert(page.key);
        self.named.insert(page.key, Arc::new(page));
        if self.named.len() > MAX_PAGES_NAMED {
            self.named.pop_last();
        }
    }

    /// Those whose key `needed` holds for.
    fn select(&self, needed: impl Fn(VoxelKey) -> bool) -> MissingPages {
        let named = self.named.values().filter(|page| needed(page.key));
        let named: Vec<_> = named.cloned().collect();
        let all = self.keys.iter().filter(|key| needed(**key)).count();
        MissingPages {
            others: (all - named.len()) as u64,
            named,
        }
    }
}

/// The hierarchy of a file, loaded.
#[derive(Debug)]
struct Loaded {
    index: Index,
    /// The pages that could not be read.
    missing: Missing,
    /// The points of the header that no page read lists.
    unlisted: u64,
    /// The nodes whose cubes lie beside the box of the header.
    beside: u64,
}

/// What is known of the hierarchy of a file.
#[derive(Debug, Default)]
enum Hierarchy {
    /// Nothing: no query has asked, or a page could not be read.
    #[default]
    Unknown,
    /// It cannot be used.
    Damaged(Fault),
    /// Its nodes.
    Known(Arc<Loaded>),
}

/// What the queries and the nodes decoded so far say of where the points are.
/// One lock guards both, so that of two threads, one that leaves nodes out and
/// one that finds points outside a node, the one that comes second is told.
/// Neither is ever taken back: once both hold, the file is refused for good
/// (D161).
#[derive(Debug, Default)]
struct Places {
    /// The nodes that hold points outside their reach.
    outside: BTreeMap<VoxelKey, Outside>,
    /// Whether a query left out nodes or pages by their cubes.
    asked_part: bool,
}

/// The points of a node that lie outside its reach.
#[derive(Clone, Copy, Debug)]
struct Outside {
    points: u64,
    /// X and Y of the first of them.
    first: [f64; 2],
}

impl Places {
    /// Notes that a node holds points outside its reach.
    fn found_outside(&mut self, key: VoxelKey, found: Outside) {
        // Read into a coarser scale, fewer of the same points are seen.
        let known = self.outside.entry(key).or_insert(found);
        known.points = known.points.max(found.points);
    }

    /// Notes whether a query left out nodes. Gives the first node known to hold
    /// points outside its reach when this query or another did: an answer may
    /// be short, and no more is given.
    fn ask(&mut self, part: bool) -> Option<(VoxelKey, Outside)> {
        self.asked_part |= part;
        let first = self.outside.first_key_value().filter(|_| self.asked_part);
        first.map(|(key, outside)| (*key, *outside))
    }
}

/// A COPC file: the LAZ file it is, its info record, and its hierarchy, which
/// the first query loads whole and which is kept. Any number of threads use
/// one file at once.
#[derive(Debug)]
pub struct CopcFile {
    las: LasFile,
    info: CopcInfo,
    hierarchy: Mutex<Hierarchy>,
    /// Held by the thread that loads the hierarchy, the others waiting for
    /// it; `hierarchy` is held only to look at it. What was loaded before a page
    /// could not be read: the bytes of its pages were given back (D135), and the
    /// next query asks for the others alone.
    loading: Mutex<Option<Tree>>,
    /// How far the box of the header reaches beyond the root cube, when it
    /// does by more than a stored step.
    beyond: Option<f64>,
    /// Whether the hierarchy says where the points are, as far as is known.
    places: Mutex<Places>,
}

/// The guard of a mutex, whose data a panic elsewhere cannot have left half
/// changed: each is changed in one step.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// [`CopcFile::slack`] along an axis, for points stored as `own` says, read as
/// `read` says, which moves them by `moved` at most.
fn slack(own: Scaling, read: Scaling, moved: f64) -> f64 {
    let rounding = if moved == 0.0 {
        0.0
    } else {
        offsets_rounding(own, read)
    };
    own.scale().abs() + moved + rounding
}

impl CopcFile {
    /// Opens a COPC file: reads what [`LasFile::open`] reads, one request for
    /// a remote file whose records fit in it, and no page of the hierarchy
    /// (IO-33).
    ///
    /// # Errors
    ///
    /// Those of [`LasFile::open`] and [`CopcInfo::of`]; a file that is not
    /// COPC.
    pub fn open(source: Arc<dyn ByteSource>) -> Result<Self, Error> {
        Self::new(LasFile::open(source)?)
    }

    /// The COPC file that an open file is ([`is_copc`](super::is_copc)).
    /// Reads nothing.
    ///
    /// # Errors
    ///
    /// Those of [`CopcInfo::of`]; a file that is not COPC.
    pub fn new(las: LasFile) -> Result<Self, Error> {
        let Some(info) = CopcInfo::of(&las)? else {
            return Err(Error::UnsupportedLas {
                location: las.location().to_string(),
                reason: "it is not a COPC file: a COPC file is a LAZ 1.4 file whose first \
                         variable-length record is the COPC info record"
                    .into(),
            });
        };
        let own = las.schema().coordinates();
        let step = [0, 1].map(|axis| own[axis].scale().abs());
        let [xmin, ymin, _, xmax, ymax, _] = las.header().bounds();
        let beyond = match las.point_count() {
            0 => None,
            _ => beyond_cube(&info, [xmin, ymin, xmax, ymax], step),
        };
        Ok(Self {
            las,
            info,
            beyond,
            hierarchy: Mutex::default(),
            loading: Mutex::default(),
            places: Mutex::default(),
        })
    }

    /// The LAZ file: its header, records, schema, CRS and point count, and
    /// the selections that [`decode`](Self::decode) takes. Its units are the
    /// chunks of its chunk table, which give every point whatever the
    /// hierarchy says: what the planner reads of a local file whose hierarchy
    /// is damaged (D84).
    pub fn las(&self) -> &LasFile {
        &self.las
    }

    /// The info record.
    pub fn info(&self) -> &CopcInfo {
        &self.info
    }

    /// The nodes with points that a query needs, in the order of the file
    /// (IO-34, IO-35): those at or above its depth limit whose cube touches
    /// its region, both closed. The cube is taken a stored step larger, for
    /// the points that rounding to the scale of the file carried over its
    /// edge, and by as much as reading the points with `selected` moves them
    /// (DM-14), for those that it carries into the region; and without end
    /// where it is a side of the root cube, for those beyond it. The nodes
    /// are for reading with `selected`, or with another selection of the same
    /// coordinates. Each node says how many points it holds and in how many
    /// bytes (IO-36).
    ///
    /// The first call reads every page of the hierarchy, whatever it asks for,
    /// and checks it (IO-34, D83): 32 bytes for each node of the file, the
    /// pages of one depth at once. It is kept, and later calls read nothing. On
    /// a thread of the computation pool, a remote file must not be asked
    /// (EN-19).
    ///
    /// # Errors
    ///
    /// A selection prepared for another file; a page that cannot be read,
    /// after which the next call goes on with the pages not read yet, unless
    /// [`nodes_but_missing`](Self::nodes_but_missing) was called for this file
    /// and went on without it; [`Error::CopcTooLarge`];
    /// [`Error::CopcHierarchy`], for a hierarchy that contradicts itself or
    /// the file, or that does not hold the points the header counts, which
    /// every later call refuses too; [`Error::CopcPlaces`], an error of the run
    /// ([`Error::concerns_run`], D161), for a query that leaves nodes out by
    /// their cubes, whether it needs any or none, once a node that was decoded
    /// held points outside its cube ([`decode`](Self::decode)), and from then on
    /// for every query of the file; [`Error::UnitTooLarge`], of the run too, for
    /// a node that the query needs and that is longer than
    /// [`ByteSource::max_unit_bytes`] (EN-42).
    pub fn nodes(&self, query: &Query, selected: &Selected) -> Result<Vec<Node>, Error> {
        Ok(self.answer(false, query, selected)?.0)
    }

    /// As [`nodes`](Self::nodes), without the nodes of the pages that cannot
    /// be read: what a run does with `--allow-missing` (IO-17). Gives the
    /// pages missing whose nodes the query needs; [`missing`](Self::missing)
    /// gives all of them, for the report of the run.
    ///
    /// The pages are asked for once, with every retry: one that is missing
    /// stays so for the file, so that every query is answered from the same
    /// nodes. Pages that one request was to bring are missing together.
    /// Everything is checked as for [`nodes`](Self::nodes) but the sum of the
    /// points, which only a whole hierarchy has: a node that a page read
    /// leaves out cannot be told from those of the missing pages.
    ///
    /// # Errors
    ///
    /// The root page cannot be read; the error of another is of the run
    /// ([`Error::concerns_run`]: it has ended, or whether the page is there is
    /// not known), after which the next call goes on with the pages not read
    /// yet; and those of [`nodes`](Self::nodes) but for the other pages.
    pub fn nodes_but_missing(
        &self,
        query: &Query,
        selected: &Selected,
    ) -> Result<(Vec<Node>, MissingPages), Error> {
        self.answer(true, query, selected)
    }

    fn answer(
        &self,
        allow_missing: bool,
        query: &Query,
        selected: &Selected,
    ) -> Result<(Vec<Node>, MissingPages), Error> {
        self.las.check(selected)?;
        // Before the error of a page, which is of the file and not of the run.
        self.ask(false)?;
        self.select(&*self.load(allow_missing)?, query, selected)
    }

    /// The pages that could not be read, and how many points of the
    /// header are in no page that was: those of the nodes the missing pages
    /// list, and of any that the others leave out. Nothing before
    /// [`nodes_but_missing`](Self::nodes_but_missing) loaded the hierarchy, nor
    /// when it is whole.
    pub fn missing(&self) -> (MissingPages, u64) {
        match &*lock(&self.hierarchy) {
            Hierarchy::Known(loaded) => (loaded.missing.select(|_| true), loaded.unlisted),
            _ => (MissingPages::default(), 0),
        }
    }

    /// The nodes and the missing pages that a query needs. An error when it or
    /// another left nodes out and one is known to hold points outside its cube.
    fn select(
        &self,
        loaded: &Loaded,
        query: &Query,
        selected: &Selected,
    ) -> Result<(Vec<Node>, MissingPages), Error> {
        let slack = self.slack(selected);
        let touched = |key: VoxelKey| {
            query
                .region
                .is_none_or(|region| region.touches_node(self.info.reach(key, slack)))
        };
        let above = |key: VoxelKey| query.depth.is_none_or(|limit| key.depth <= limit);
        let (found, left_out) = loaded.index.select(query.depth, &touched);
        // Nodes that the depth limit leaves out are not missed; those of a
        // missing page beside the region are left out as nodes are.
        let others_left_out = left_out
            || loaded
                .missing
                .keys
                .iter()
                .any(|&key| above(key) && !touched(key));
        // Asked of the query and not of its nodes: it may leave out all.
        self.ask(others_left_out)?;
        let most = self.las.source().max_unit_bytes();
        let nodes = found
            .iter()
            .map(|e| {
                let bytes = e.start..e.start + u64::from(e.size);
                if u64::from(e.size) > most {
                    return Err(Error::UnitTooLarge {
                        location: self.las.location().to_string(),
                        unit: format!("the node {} of its COPC hierarchy", e.key),
                        bytes,
                        most,
                    });
                }
                Ok(Node {
                    key: e.key,
                    bytes,
                    points: e.points,
                    cube: self.info.cube(e.key),
                    slack,
                    others_left_out,
                })
            })
            .collect::<Result<_, _>>()?;
        let missing = loaded.missing.select(|key| above(key) && touched(key));
        Ok((nodes, missing))
    }

    /// The hierarchy, loaded once. One that pages are missing from stays so
    /// for the file (IO-36), and is an error for a caller that does not allow
    /// it.
    fn load(&self, allow_missing: bool) -> Result<Arc<Loaded>, Error> {
        let known = || match &*lock(&self.hierarchy) {
            Hierarchy::Known(loaded) => Some(match loaded.missing.named.values().next() {
                Some(page) if !allow_missing => Err(self.gone_on_without(page)),
                _ => Ok(Arc::clone(loaded)),
            }),
            Hierarchy::Damaged(fault) => Some(Err(self.wrong(fault))),
            Hierarchy::Unknown => None,
        };
        if let Some(known) = known() {
            return known;
        }
        let mut loading = lock(&self.loading);
        // Loaded while this thread waited.
        if let Some(known) = known() {
            return known;
        }
        let (tree, missing) = self.read_pages(allow_missing, &mut loading)?;
        if let Some(fault) = tree.fault() {
            let error = self.wrong(fault);
            *lock(&self.hierarchy) = Hierarchy::Damaged(fault.clone());
            return Err(error);
        }
        let (index, unlisted) = tree.into_index();
        let beside = self.beside_the_box(&index);
        let loaded = Arc::new(Loaded {
            index,
            missing,
            unlisted,
            beside,
        });
        *lock(&self.hierarchy) = Hierarchy::Known(Arc::clone(&loaded));
        Ok(loaded)
    }

    /// How many nodes cannot hold a point of the box of the header, by their
    /// cubes: they hold points, so either the box or the cube is wrong. None
    /// when the box is not one.
    fn beside_the_box(&self, index: &Index) -> u64 {
        let [xmin, ymin, _, xmax, ymax, _] = self.las.header().bounds();
        let Ok(bounds) = BoundingBox::new(xmin, ymin, xmax, ymax) else {
            return 0;
        };
        let own = self.las.schema().coordinates();
        let step = [own[0].scale().abs(), own[1].scale().abs()];
        let region = Region::Rectangle(bounds);
        let touched = |key| region.touches_node(self.info.reach(key, step));
        (index.len() - index.select(None, &touched).0.len()) as u64
    }

    /// The error of a query that allows no missing page, on a file whose
    /// hierarchy was loaded without this one.
    fn gone_on_without(&self, page: &MissingPage) -> Error {
        Error::InvalidLas {
            location: self.las.location().to_string(),
            offset: Some(page.bytes.start),
            reason: format!(
                "the page of the node {} of its COPC hierarchy could not be read, and earlier \
                 queries of the file were answered without it ({})",
                page.key, page.error
            ),
        }
    }

    /// Reads the pages of the hierarchy, those of one depth at once, and the
    /// pages that could not be read, when that is allowed. Stops at a fault,
    /// which the tree holds. Goes on from the tree `loading`, where it leaves
    /// what it has when a page is an error.
    fn read_pages(
        &self,
        allow_missing: bool,
        loading: &mut Option<Tree>,
    ) -> Result<(Tree, Missing), Error> {
        let mut tree = loading.take().unwrap_or_else(|| {
            Tree::new(
                self.info.root_page(),
                Limits {
                    data: u64::from(self.las.header().offset_to_point_data()),
                    length: self.las.source().length(),
                    points: self.las.point_count(),
                },
            )
        });
        let mut missing = Missing::default();
        // Each turn reads the pages that the last one named: a pointer leads
        // below its own page, so there are at most as many turns as depths.
        while tree.fault().is_none() {
            let pages: Vec<(VoxelKey, Range<u64>)> = tree
                .pending()
                .filter(|(key, _)| !missing.keys.contains(key))
                .collect();
            if pages.is_empty() {
                break;
            }
            let batch = Batch::new(pages.iter().map(|(_, bytes)| {
                BatchRead::range(
                    Arc::clone(self.las.source()),
                    bytes.clone(),
                    ReadKind::Metadata,
                )
            }));
            // In the order of their keys, whatever the order they came in, so
            // that a fault is the same one each time.
            let mut read = BTreeMap::new();
            for (i, bytes) in batch {
                let (key, range) = pages[i].clone();
                match bytes {
                    Ok(bytes) => {
                        read.insert(key, (range, bytes));
                    }
                    Err(error)
                        if allow_missing && key != VoxelKey::ROOT && !error.concerns_run() =>
                    {
                        let bytes = range;
                        missing.insert(MissingPage { key, bytes, error });
                    }
                    Err(error) => {
                        *loading = Some(tree);
                        return Err(error);
                    }
                }
            }
            for (key, (range, bytes)) in read {
                tree.load(key, &bytes);
                forget_metadata_range(self.las.source(), &range);
            }
        }
        Ok((tree, missing))
    }

    /// How far beyond the cubes of their nodes the points read with `selected`
    /// may lie, along X and Y, but for the rounding of `f64`: a stored step,
    /// and what the conversion moves them by, a margin where points are tested
    /// on the coordinates of the file (DM-23, D136).
    fn slack(&self, selected: &Selected) -> [f64; 2] {
        let own = self.las.schema().coordinates();
        let read = selected.schema().coordinates();
        let moved = selected.most_moved();
        [0, 1].map(|axis| slack(own[axis], read[axis], moved[axis]))
    }

    /// A fault of the hierarchy, as an error of a kind of its own: the planner
    /// reads a local file as the LAZ file it is, with a warning, refuses a
    /// remote one (D84), and skips neither (IO-17).
    /// One too large to be read is treated the same way, and said not to be
    /// damaged (D87).
    fn wrong(&self, fault: &Fault) -> Error {
        let location = self.las.location().to_string();
        if fault.too_large {
            return Error::CopcTooLarge {
                location,
                reason: fault.reason.clone(),
            };
        }
        Error::CopcHierarchy {
            location,
            offset: fault.at,
            reason: fault.reason.clone(),
        }
    }

    /// Notes whether a query left nodes out by their cubes. An error when one
    /// did, this or another, and a node is known to hold points outside its
    /// cube.
    fn ask(&self, part: bool) -> Result<(), Error> {
        let refused = lock(&self.places).ask(part);
        refused.map_or(Ok(()), |(key, outside)| Err(self.misplaced(key, &outside)))
    }

    /// The error of a node that holds points outside its cube. Its words hold
    /// for whoever gets it, in whatever order the node was read and the regions
    /// were asked for.
    fn misplaced(&self, key: VoxelKey, outside: &Outside) -> Error {
        let ([x, y], cube) = (outside.first, self.info.cube(key));
        Error::CopcPlaces {
            location: self.las.location().to_string(),
            reason: format!(
                "the node {key} of its COPC hierarchy holds a point at X {x} and Y {y}, outside \
                 the cube of the node, X {} to {} and Y {} to {}: the hierarchy does not say \
                 where the points are, so that what was read for a region of the file, before or \
                 now, may lack points",
                cube[0], cube[3], cube[1], cube[4]
            ),
        }
    }

    /// Starts reading the compressed points of `nodes`, which the scheduler
    /// merges where they lie near each other (IO-10). The batch gives each,
    /// by its index in `nodes`, as it arrives, with its own error (IO-17);
    /// the bytes of one go to [`decode`](Self::decode).
    pub fn batch(&self, nodes: &[Node]) -> Batch {
        Batch::new(self.reads(nodes))
    }

    /// The reads of `nodes`, in their order, for [`Units`](crate::Units), which
    /// fetches the nodes of the chunks of a run.
    pub fn reads(&self, nodes: &[Node]) -> Vec<BatchRead> {
        let read = |node: &Node| {
            let source = Arc::clone(self.las.source());
            BatchRead::range(source, node.bytes(), ReadKind::Points)
        };
        nodes.iter().map(read).collect()
    }

    /// The points of a node of this file from its bytes, with the attributes
    /// `selected` prepared for [`las`](Self::las), in the order of the file:
    /// every point, those outside the region of the query included, which the
    /// engine drops (DM-23).
    ///
    /// The bytes must bear out what the hierarchy said: the chunk holds the
    /// points counted, no more and no fewer, and ends where they end
    /// (IO-29). A point that lies outside the cube of its node, beyond what
    /// [`nodes`](Self::nodes) allows for, shows that the hierarchy does not
    /// say where points are. When a query of this file left out nodes or pages
    /// on its word, that is an error, whichever query the node was selected
    /// for, since the answer given may be short, and from then on every node of
    /// the file and every query gives it, those with nothing wrong too: the run
    /// ends (D161). When none did, it is a warning, and a query that leaves some
    /// out later is the error ([`nodes`](Self::nodes)).
    ///
    /// # Errors
    ///
    /// Those of [`LasFile::decode`], for a node whose bytes do not hold its
    /// points. [`Error::CopcPlaces`], an error of the run
    /// ([`Error::concerns_run`]) and never a missing unit: for a point outside
    /// the cube of its node, when others were left out, as above; and for a node
    /// selected for a region with a selection that moves the points less than
    /// `selected` does, which is no fault of the node.
    pub fn decode(
        &self,
        node: &Node,
        bytes: &[u8],
        selected: &Selected,
    ) -> Result<PointCloud, Error> {
        // Before the bytes are looked at: what is wrong with them may be of the
        // node. The node may come from a query of the same file opened once
        // more.
        self.ask(node.others_left_out)?;
        let slack = self.slack(selected);
        if node.others_left_out && (0..2).any(|axis| slack[axis] > node.slack[axis]) {
            return Err(Error::CopcPlaces {
                location: self.las.location().to_string(),
                reason: format!(
                    "the node {} was selected for points read into another scale: this one moves \
                     them farther, and nodes with points of the region may have been left out",
                    node.key
                ),
            });
        }
        let cloud = self.las.decode(&node.unit(), bytes, selected)?;
        let read = cloud.schema().coordinates();
        let reach = self.info.reach(node.key, slack);
        let place = |i: usize| {
            [
                read[0].coordinate(cloud.x()[i]),
                read[1].coordinate(cloud.y()[i]),
            ]
        };
        let outside = |i: &usize| {
            let p = place(*i);
            (0..2).any(|axis| p[axis] < reach[axis] || p[axis] > reach[axis + 2])
        };
        if let Some(first) = (0..cloud.len()).find(outside) {
            let found = Outside {
                points: (first..cloud.len()).filter(outside).count() as u64,
                first: place(first),
            };
            lock(&self.places).found_outside(node.key, found);
        }
        // Also of a sound node: another thread may have found one meanwhile, or
        // asked for a region.
        self.ask(false)?;
        Ok(cloud)
    }

    /// Reads the points of a node: [`batch`](Self::batch) and
    /// [`decode`](Self::decode) of one, on the calling thread.
    ///
    /// # Errors
    ///
    /// Those of [`decode`](Self::decode) and of the source.
    pub fn read(&self, node: &Node, selected: &Selected) -> Result<PointCloud, Error> {
        self.ask(node.others_left_out)?;
        self.decode(node, &self.las.source().read(node.bytes())?, selected)
    }

    /// What the reader tolerated: the warnings of [`LasFile::warnings`], a
    /// header whose box reaches beyond the root cube, nodes that lie beside
    /// that box, once the hierarchy is loaded, and the points that
    /// nodes decoded so far hold outside their cubes.
    pub fn warnings(&self) -> Vec<Warning> {
        let mut warnings = self.las.warnings();
        if let Some(by) = self.beyond {
            warnings.push(Warning {
                location: self.las.location().clone(),
                kind: WarningKind::BoundsBeyondCube { by: by.to_bits() },
            });
        }
        if let Hierarchy::Known(loaded) = &*lock(&self.hierarchy)
            && loaded.beside > 0
        {
            warnings.push(Warning {
                location: self.las.location().clone(),
                kind: WarningKind::NodesBesideBounds {
                    nodes: loaded.beside,
                    of: loaded.index.len() as u64,
                },
            });
        }
        let outside = &lock(&self.places).outside;
        if !outside.is_empty() {
            warnings.push(Warning {
                location: self.las.location().clone(),
                kind: WarningKind::PointsOutsideNodes {
                    points: outside.values().map(|o| o.points).sum(),
                    nodes: outside.len() as u64,
                },
            });
        }
        warnings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outside(points: u64) -> Outside {
        Outside {
            points,
            first: [0.0; 2],
        }
    }

    /// What was found of a node stands when a read into a coarser scale finds
    /// less, and each order of the two facts is told, to who left nothing out
    /// too.
    #[test]
    fn what_was_found_of_a_node_stands() {
        let mut places = Places::default();
        for points in [3, 1, 2] {
            places.found_outside(VoxelKey::ROOT, outside(points));
            assert!(places.ask(false).is_none());
        }
        assert_eq!(places.outside[&VoxelKey::ROOT].points, 3);
        for part in [true, false] {
            assert_eq!(places.ask(part).unwrap().0, VoxelKey::ROOT);
        }
        let mut places = Places::default();
        assert!(places.ask(true).is_none());
        places.found_outside(VoxelKey::ROOT, outside(1));
        assert!(places.ask(false).is_some());
    }

    /// An offset far from the points makes their coordinates coarse, and the
    /// slack has room for it: the coordinates computed there are off by more
    /// than the step and the half step alone.
    #[test]
    fn an_offset_far_away_adds_its_rounding() {
        let own = Scaling::new(1e-6, 500_000.0).unwrap();
        // Steps of a micrometre from 10^15, where an f64 has steps of 0.125.
        let read = Scaling::new(1e-6, 1e15).unwrap();
        assert_eq!(slack(own, own, 0.0), 1e-6);
        let far = slack(own, read, 0.5e-6);
        let off = (1..100)
            .map(|i| {
                let x = own.coordinate(i * 10_007);
                let back = read.offset() + read.scale() * ((x - read.offset()) / read.scale());
                (back - x).abs()
            })
            .fold(0.0, f64::max);
        assert!(off > 1.5e-6 && far > off, "{far} for {off}");
    }

    /// A region that starts where the reach of a node ends selects it, and one
    /// that starts just beyond does not: the test of a node has all its edges,
    /// where that of a cell of a LAX index has two.
    #[test]
    fn a_node_has_its_east_and_north_edges() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/golden/copc/made/small.copc.laz"
        );
        let file = CopcFile::open(Arc::new(crate::LocalFile::open(path).unwrap())).unwrap();
        let selected = file.las.select(&crate::las::Selection::all());
        let node = VoxelKey {
            depth: 1,
            x: 0,
            y: 0,
            z: 1,
        };
        let [_, _, xmax, ymax] = file.info.reach(node, file.slack(&selected));
        let far = 1e9;
        for (x, y, touched) in [
            (xmax, -far, true),
            (xmax.next_up(), -far, false),
            (-far, ymax, true),
            (-far, ymax.next_up(), false),
        ] {
            let query = Query {
                region: Some(Region::Rectangle(BoundingBox::new(x, y, far, far).unwrap())),
                depth: Some(1),
            };
            let nodes = file.nodes(&query, &selected).unwrap();
            assert_eq!(nodes.iter().any(|n| n.key == node), touched, "{x} {y}");
        }
    }

    /// The pages of the lowest keys are named, in whatever order they come;
    /// a query is told of every one that it needs.
    #[test]
    fn missing_pages_are_named_up_to_a_number() {
        let key = |x| VoxelKey {
            depth: 12,
            x,
            y: 0,
            z: 0,
        };
        let most = MAX_PAGES_NAMED as u32;
        for (pages, others) in [(most, 0), (most + 7, 7)] {
            let mut missing = Missing::default();
            for x in (0..pages).rev() {
                missing.insert(MissingPage {
                    key: key(x),
                    bytes: 0..32,
                    error: Error::NoNetwork {
                        location: String::new(),
                    },
                });
            }
            let all = missing.select(|_| true);
            assert_eq!((all.others, all.count()), (others, u64::from(pages)));
            let named: Vec<_> = all.named.iter().map(|page| page.key).collect();
            assert_eq!(named, (0..most).map(key).collect::<Vec<_>>());
            let last = missing.select(|k| k.x + 3 >= most);
            assert_eq!((last.named.len() as u64, last.others), (3, others));
        }
    }

    /// A page that is counted and not named lies beside a region as a named one
    /// does: the nodes know that the query left something out (D86), and the
    /// query is refused once a node is known to be misplaced.
    #[test]
    fn a_page_that_is_not_named_is_left_out_by_a_region() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/golden/copc/made/small.copc.laz"
        );
        let file = CopcFile::open(Arc::new(crate::LocalFile::open(path).unwrap())).unwrap();
        let selected = file.las.select(&crate::las::Selection::all());
        // The easternmost cube of depth 20, which no node of the file is as
        // narrow as: the region ends before it, and touches every node.
        let last = VoxelKey {
            depth: 20,
            x: (1 << 20) - 1,
            y: 0,
            z: 0,
        };
        let far = 1e9;
        let east = file.info.reach(last, file.slack(&selected))[0].next_down();
        // One below the depth limit of a query is not needed, whatever its place.
        for (beside, depth, left_out) in [
            (false, None, false),
            (true, None, true),
            (true, Some(20), true),
            (true, Some(19), false),
        ] {
            let query = Query {
                region: Some(Region::Rectangle(
                    BoundingBox::new(-far, -far, east, far).unwrap(),
                )),
                depth,
            };
            let (tree, mut missing) = file.read_pages(true, &mut None).unwrap();
            let (index, unlisted) = tree.into_index();
            let first = (0..MAX_PAGES_NAMED as u32).map(|x| VoxelKey {
                depth: 12,
                x,
                y: 0,
                z: 0,
            });
            for key in first.chain(beside.then_some(last)) {
                missing.insert(MissingPage {
                    key,
                    bytes: 0..32,
                    error: Error::NoNetwork {
                        location: String::new(),
                    },
                });
            }
            assert!(!missing.named.contains_key(&last));
            let loaded = Loaded {
                index,
                missing,
                unlisted,
                beside: 0,
            };
            let (nodes, pages) = file.select(&loaded, &query, &selected).unwrap();
            assert_eq!((pages.named.len(), pages.others), (MAX_PAGES_NAMED, 0));
            assert!(!nodes.is_empty());
            assert!(nodes.iter().all(|n| n.others_left_out == left_out));
            lock(&file.places).found_outside(VoxelKey::ROOT, outside(1));
            let known = file.select(&loaded, &query, &selected);
            assert_eq!(known.is_err(), left_out);
            *lock(&file.places) = Places::default();
        }
    }
}
