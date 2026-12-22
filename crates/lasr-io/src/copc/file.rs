//! A COPC file opened on a byte source, the nodes a query needs, and their
//! points (IO-33 to IO-36).

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lasr_core::cloud::PointCloud;

use super::hierarchy::{Limits, Node, Tree, VoxelKey};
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

/// A COPC file: the LAZ file it is, its info record, and its hierarchy,
/// loaded page by page as queries need it and kept. Any number of threads use
/// one file at once.
#[derive(Debug)]
pub struct CopcFile {
    las: LasFile,
    info: CopcInfo,
    tree: Mutex<Tree>,
    /// How far the box of the header reaches beyond the root cube, when it
    /// does by more than a stored step.
    beyond: Option<f64>,
    /// The points found outside the reach of their nodes, by node.
    misplaced: Mutex<BTreeMap<VoxelKey, u64>>,
}

/// The guard of a mutex, whose data a panic elsewhere cannot have left half
/// changed: a tree that was being loaded holds what it had checked.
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
        let tree = Tree::new(
            info.root_page(),
            Limits {
                data: u64::from(las.header().offset_to_point_data()),
                length: las.source().length(),
                points: las.point_count(),
            },
        );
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
            tree: Mutex::new(tree),
            misplaced: Mutex::default(),
        })
    }

    /// The LAZ file: its header, records, schema, CRS and point count, and
    /// the selections that [`decode`](Self::decode) takes.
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
    /// The first query reads the root page; a query reads each other page
    /// whose node it needs, at the depth limit included, unless an earlier
    /// one did. The pages of one depth are read at once. On a thread of the
    /// computation pool, a remote file must not be asked (EN-19).
    ///
    /// # Errors
    ///
    /// A selection prepared for another file; a page that cannot be read,
    /// which the next call tries again; [`Error::CopcHierarchy`], for a
    /// hierarchy that contradicts itself or the file, or that, loaded whole,
    /// does not hold the points the header counts, which every later call
    /// refuses too.
    pub fn nodes(&self, query: &Query, selected: &Selected) -> Result<Vec<Node>, Error> {
        let (nodes, missing) = self.select(query, selected, false)?;
        debug_assert!(missing.is_empty());
        Ok(nodes)
    }

    /// As [`nodes`](Self::nodes), leaving out the nodes of the pages that
    /// cannot be read, which it gives: what a run does with
    /// `--allow-missing`, whose report lists them (IO-17). The points of
    /// those nodes are not in the answer, nor is their number known. Pages
    /// that one request was to bring are missing together. Nothing remembers
    /// them: the next call that needs one asks for it again, with every
    /// retry, gives it again when it still fails, and gives its nodes when it
    /// no longer does.
    ///
    /// # Errors
    ///
    /// The root page cannot be read; the run was cancelled; and the faults of
    /// [`nodes`](Self::nodes).
    pub fn nodes_but_missing(
        &self,
        query: &Query,
        selected: &Selected,
    ) -> Result<(Vec<Node>, Vec<MissingPage>), Error> {
        self.select(query, selected, true)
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

    fn select(
        &self,
        query: &Query,
        selected: &Selected,
        allow_missing: bool,
    ) -> Result<(Vec<Node>, Vec<MissingPage>), Error> {
        self.las.check(selected)?;
        let slack = self.slack(selected);
        let above = |key: VoxelKey| query.depth.is_none_or(|limit| key.depth <= limit);
        let touched = |key: VoxelKey| {
            query
                .region
                .is_none_or(|region| region.touches(self.info.reach(key, slack)))
        };
        let needed = |key: VoxelKey| above(key) && touched(key);
        let mut missing: BTreeMap<VoxelKey, MissingPage> = BTreeMap::new();
        // Each turn loads the pages that the last one named: a pointer leads
        // below its own page, so there are at most as many turns as depths.
        loop {
            // Not held while the pages are read: another thread may load the
            // same ones, which costs nothing for a remote file (IO-11).
            let pages: Vec<(VoxelKey, Range<u64>)> = {
                let tree = lock(&self.tree);
                self.sound(&tree)?;
                let pages: Vec<_> = tree
                    .pending()
                    .filter(|(key, _)| needed(*key) && !missing.contains_key(key))
                    .collect();
                if pages.is_empty() {
                    // Counted first: a list that grows holds three times
                    // what it ends with.
                    let found = || tree.nodes().filter(|(key, ..)| needed(*key));
                    let mut nodes = Vec::with_capacity(found().count());
                    // Those the depth limit leaves out are not missed.
                    let others_left_out = query.region.is_some()
                        && (tree.nodes().any(|(key, ..)| above(key) && !touched(key))
                            || tree.pending().any(|(key, _)| above(key) && !touched(key)));
                    nodes.extend(found().map(|(key, bytes, points)| Node {
                        key,
                        bytes,
                        points,
                        cube: self.info.cube(key),
                        slack,
                        others_left_out,
                    }));
                    return Ok((nodes, missing.into_values().collect()));
                }
                pages
            };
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
                        missing.insert(key, MissingPage { key, bytes, error });
                    }
                    Err(error) => return Err(error),
                }
            }
            let mut tree = lock(&self.tree);
            for (key, bytes) in read {
                tree.load(key, &bytes);
            }
            self.sound(&tree)?;
        }
    }

    /// The fault of the hierarchy, as an error of the file.
    fn sound(&self, tree: &Tree) -> Result<(), Error> {
        match tree.fault() {
            None => Ok(()),
            Some(fault) => Err(self.wrong(fault.at, fault.reason.clone())),
        }
    }

    /// A fault of the hierarchy, of a kind that no caller skips.
    fn wrong(&self, offset: u64, reason: String) -> Error {
        Error::CopcHierarchy {
            location: self.las.location().to_string(),
            offset,
            reason,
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
                return Err(self.wrong(
                    node.bytes.start,
                    format!(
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
                ));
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
