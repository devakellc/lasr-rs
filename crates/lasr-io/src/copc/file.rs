//! A COPC file opened on a byte source, the nodes a query needs, and their
//! points (IO-33 to IO-36).

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lasr_core::cloud::PointCloud;

use super::hierarchy::{Fault, Index, Limits, Node, Tree, VoxelKey};
use super::info::{CopcInfo, beyond_cube};
use super::region::Region;
use crate::batch::{Batch, BatchRead, ReadKind};
use crate::error::Error;
use crate::las::{LasFile, Selected};
use crate::source::ByteSource;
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

/// The hierarchy of a file, loaded.
#[derive(Debug)]
struct Loaded {
    index: Index,
    /// The pages that could not be read, by key.
    missing: Vec<Arc<MissingPage>>,
    /// The points of the header that no page read lists.
    unlisted: u64,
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

/// A COPC file: the LAZ file it is, its info record, and its hierarchy, which
/// the first query loads whole and which is kept. Any number of threads use
/// one file at once.
#[derive(Debug)]
pub struct CopcFile {
    las: LasFile,
    info: CopcInfo,
    hierarchy: Mutex<Hierarchy>,
    /// Held by the thread that loads the hierarchy, the others waiting for
    /// it; `hierarchy` is held only to look at it.
    loading: Mutex<()>,
    /// How far the box of the header reaches beyond the root cube, when it
    /// does by more than a stored step.
    beyond: Option<f64>,
    /// The points found outside the reach of their nodes, by node.
    misplaced: Mutex<BTreeMap<VoxelKey, u64>>,
}

/// The guard of a mutex, whose data a panic elsewhere cannot have left half
/// changed: each is changed in one step.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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
            misplaced: Mutex::default(),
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
    /// after which the next call reads the hierarchy again;
    /// [`Error::CopcHierarchy`], for a hierarchy that contradicts itself or
    /// the file, or that does not hold the points the header counts, which
    /// every later call refuses too.
    pub fn nodes(&self, query: &Query, selected: &Selected) -> Result<Vec<Node>, Error> {
        self.las.check(selected)?;
        Ok(self.select(&*self.load(false)?, query, selected).0)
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
    /// The root page cannot be read; the run was cancelled; and those of
    /// [`nodes`](Self::nodes) but for the other pages.
    pub fn nodes_but_missing(
        &self,
        query: &Query,
        selected: &Selected,
    ) -> Result<(Vec<Node>, Vec<Arc<MissingPage>>), Error> {
        self.las.check(selected)?;
        Ok(self.select(&*self.load(true)?, query, selected))
    }

    /// The pages that could not be read, by key, and how many points of the
    /// header are in no page that was: those of the nodes the missing pages
    /// list, and of any that the others leave out. Nothing before
    /// [`nodes_but_missing`](Self::nodes_but_missing) loaded the hierarchy, nor
    /// when it is whole.
    pub fn missing(&self) -> (Vec<Arc<MissingPage>>, u64) {
        match &*lock(&self.hierarchy) {
            Hierarchy::Known(loaded) => (loaded.missing.clone(), loaded.unlisted),
            _ => (Vec::new(), 0),
        }
    }

    /// The nodes and the missing pages that a query needs.
    fn select(
        &self,
        loaded: &Loaded,
        query: &Query,
        selected: &Selected,
    ) -> (Vec<Node>, Vec<Arc<MissingPage>>) {
        let slack = self.slack(selected);
        let touched = |key: VoxelKey| {
            query
                .region
                .is_none_or(|region| region.touches(self.info.reach(key, slack)))
        };
        let above = |key: VoxelKey| query.depth.is_none_or(|limit| key.depth <= limit);
        let (found, left_out) = loaded.index.select(query.depth, &touched);
        // Nodes that the depth limit leaves out are not missed; those of a
        // missing page beside the region are left out as nodes are.
        let others_left_out = left_out
            || loaded
                .missing
                .iter()
                .any(|m| above(m.key) && !touched(m.key));
        let nodes = found
            .iter()
            .map(|e| Node {
                key: e.key,
                bytes: e.start..e.start + u64::from(e.size),
                points: e.points,
                cube: self.info.cube(e.key),
                slack,
                others_left_out,
            })
            .collect();
        let missing = loaded.missing.iter();
        let missing = missing.filter(|m| above(m.key) && touched(m.key));
        (nodes, missing.cloned().collect())
    }

    /// The hierarchy, loaded once. One that pages are missing from is loaded
    /// again for a caller that does not allow it.
    fn load(&self, allow_missing: bool) -> Result<Arc<Loaded>, Error> {
        let known = || match &*lock(&self.hierarchy) {
            Hierarchy::Known(loaded) if allow_missing || loaded.missing.is_empty() => {
                Some(Ok(Arc::clone(loaded)))
            }
            Hierarchy::Damaged(fault) => Some(Err(self.wrong(fault))),
            _ => None,
        };
        if let Some(known) = known() {
            return known;
        }
        let _loading = lock(&self.loading);
        // Loaded while this thread waited.
        if let Some(known) = known() {
            return known;
        }
        let (tree, missing) = self.read_pages(allow_missing)?;
        if let Some(fault) = tree.fault() {
            let error = self.wrong(fault);
            *lock(&self.hierarchy) = Hierarchy::Damaged(fault.clone());
            return Err(error);
        }
        let (index, unlisted) = tree.into_index();
        let loaded = Arc::new(Loaded {
            index,
            missing,
            unlisted,
        });
        *lock(&self.hierarchy) = Hierarchy::Known(Arc::clone(&loaded));
        Ok(loaded)
    }

    /// Reads the pages of the hierarchy, those of one depth at once, and the
    /// pages that could not be read, when that is allowed. Stops at a fault,
    /// which the tree holds.
    fn read_pages(&self, allow_missing: bool) -> Result<(Tree, Vec<Arc<MissingPage>>), Error> {
        let mut tree = Tree::new(
            self.info.root_page(),
            Limits {
                data: u64::from(self.las.header().offset_to_point_data()),
                length: self.las.source().length(),
                points: self.las.point_count(),
            },
        );
        let mut missing: BTreeMap<VoxelKey, Arc<MissingPage>> = BTreeMap::new();
        // Each turn reads the pages that the last one named: a pointer leads
        // below its own page, so there are at most as many turns as depths.
        while tree.fault().is_none() {
            let pages: Vec<(VoxelKey, Range<u64>)> = tree
                .pending()
                .filter(|(key, _)| !missing.contains_key(key))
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
                        read.insert(key, bytes);
                    }
                    Err(error)
                        if allow_missing
                            && key != VoxelKey::ROOT
                            && !matches!(error, Error::Cancelled { .. }) =>
                    {
                        let bytes = range;
                        missing.insert(key, Arc::new(MissingPage { key, bytes, error }));
                    }
                    Err(error) => return Err(error),
                }
            }
            for (key, bytes) in read {
                tree.load(key, &bytes);
            }
        }
        Ok((tree, missing.into_values().collect()))
    }

    /// How far beyond the cubes of their nodes the points read with `selected`
    /// may lie, along X and Y, but for the rounding of `f64`: a stored step,
    /// and what the conversion moves them by.
    fn slack(&self, selected: &Selected) -> [f64; 2] {
        let own = self.las.schema().coordinates();
        let read = selected.schema().coordinates();
        let moved = selected.most_moved();
        [0, 1].map(|axis| {
            // Of the coordinates as either scale and offset gives them, which
            // an offset far from the points makes large.
            let rounding = if moved[axis] == 0.0 {
                0.0
            } else {
                8.0 * f64::EPSILON * (own[axis].offset().abs() + read[axis].offset().abs())
            };
            own[axis].scale().abs() + moved[axis] + rounding
        })
    }

    /// A fault of the hierarchy, as an error of a kind of its own: the planner
    /// reads a local file as the LAZ file it is, with a warning, refuses a
    /// remote one (D84), and skips neither (IO-17).
    fn wrong(&self, fault: &Fault) -> Error {
        Error::CopcHierarchy {
            location: self.las.location().to_string(),
            offset: fault.at,
            reason: fault.reason.clone(),
        }
    }

    /// Starts reading the compressed points of `nodes`, which the scheduler
    /// merges where they lie near each other (IO-10). The batch gives each,
    /// by its index in `nodes`, as it arrives, with its own error (IO-17);
    /// the bytes of one go to [`decode`](Self::decode).
    pub fn batch(&self, nodes: &[Node]) -> Batch {
        Batch::new(nodes.iter().map(|node| {
            BatchRead::range(
                Arc::clone(self.las.source()),
                node.bytes(),
                ReadKind::Points,
            )
        }))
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
    /// say where points are. When the query left out nodes or pages on its
    /// word, that is an error; when it left out none, it is a warning.
    ///
    /// # Errors
    ///
    /// Those of [`LasFile::decode`], for a node whose bytes do not hold its
    /// points; [`Error::CopcHierarchy`] for a point outside the cube of its
    /// node, when others were left out, which says that points of the region
    /// may be in none of the nodes selected; a node selected for a region
    /// with a selection that moves the points less than `selected` does.
    pub fn decode(
        &self,
        node: &Node,
        bytes: &[u8],
        selected: &Selected,
    ) -> Result<PointCloud, Error> {
        let slack = self.slack(selected);
        if node.others_left_out && (0..2).any(|axis| slack[axis] > node.slack[axis]) {
            return Err(Error::InvalidLas {
                location: self.las.location().to_string(),
                offset: None,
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
            if node.others_left_out {
                let ([x, y], cube) = (place(first), node.cube);
                return Err(self.wrong(&Fault {
                    at: node.bytes.start,
                    reason: format!(
                        "the point {} of the node {} of its COPC hierarchy, at X {x} and Y {y}, \
                         lies outside the cube of the node, X {} to {} and Y {} to {}: the \
                         hierarchy does not say where the points are, and a query of a region \
                         would miss some",
                        first + 1,
                        node.key,
                        cube[0],
                        cube[3],
                        cube[1],
                        cube[4]
                    ),
                }));
            }
            let points = (first..cloud.len()).filter(outside).count() as u64;
            lock(&self.misplaced).insert(node.key, points);
        }
        Ok(cloud)
    }

    /// Reads the points of a node: [`batch`](Self::batch) and
    /// [`decode`](Self::decode) of one, on the calling thread.
    ///
    /// # Errors
    ///
    /// Those of [`decode`](Self::decode) and of the source.
    pub fn read(&self, node: &Node, selected: &Selected) -> Result<PointCloud, Error> {
        self.decode(node, &self.las.source().read(node.bytes())?, selected)
    }

    /// What the reader tolerated: the warnings of [`LasFile::warnings`], a
    /// header whose box reaches beyond the root cube, and the points that
    /// nodes decoded so far hold outside their cubes.
    pub fn warnings(&self) -> Vec<Warning> {
        let mut warnings = self.las.warnings();
        if let Some(by) = self.beyond {
            warnings.push(Warning {
                location: self.las.location().clone(),
                kind: WarningKind::BoundsBeyondCube { by: by.to_bits() },
            });
        }
        let misplaced = lock(&self.misplaced);
        if !misplaced.is_empty() {
            warnings.push(Warning {
                location: self.las.location().clone(),
                kind: WarningKind::PointsOutsideNodes {
                    points: misplaced.values().sum(),
                    nodes: misplaced.len() as u64,
                },
            });
        }
        warnings
    }
}
