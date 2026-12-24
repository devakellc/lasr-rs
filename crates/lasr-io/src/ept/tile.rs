//! The tiles of an EPT dataset (IO-40): fetched whole, opened from memory,
//! and read as LAZ files in the scales and offsets of the dataset.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use lasr_core::attribute::{Scaling, canonical};
use lasr_core::cloud::PointCloud;
use lasr_core::schema::Schema;

use super::hierarchy::EptNode;
use super::ledger::EptUnit;
use super::reads::Reads;
use super::{EptDataset, advise, lock};
use crate::batch::{BatchRead, ReadKind};
use crate::error::Error;
use crate::las::{LasFile, Selected, Selection};
use crate::memory::MemorySource;
use crate::source::ByteSources;
use crate::units::UnitBytes;
use crate::warning::{Warning, WarningKind};

/// The tiles of some nodes, as they arrive: not in the order of the nodes
/// when the dataset is remote. A tile that is left out (IO-17) is not given,
/// also when it was asked for before and arrived since: what is listed as
/// missing is missing for whoever comes to it later.
///
/// All the reads of a remote dataset are handed to the I/O scheduler at once.
/// Beside the tiles taken, this holds those that arrived and wait. Once both
/// pass `SchedulerSettings::max_held_bytes` (512 MiB), no other request starts
/// until some are decoded and dropped, but for one that the caller waits for
/// (IO-14). Of a local dataset one tile is read each time one is asked for, and
/// nothing waits.
///
/// The tiles of the chunks of a run, which may need the same ones, are fetched
/// through [`Units`](crate::Units) instead: [`EptDataset::read_of`] gives the
/// read of a tile, and [`EptDataset::fetched`] takes what it brought.
pub struct EptTiles<'d> {
    dataset: &'d EptDataset,
    /// The probe tile, if it is one of the nodes.
    held: Option<EptNode>,
    nodes: Vec<EptNode>,
    sources: &'d ByteSources,
    reads: Reads<'d>,
}

impl<'d> EptTiles<'d> {
    pub(super) fn new(
        dataset: &'d EptDataset,
        sources: &'d ByteSources,
        nodes: &[EptNode],
    ) -> Result<Self, Error> {
        let probe = dataset.probe.node.key;
        let held = nodes.iter().copied().find(|node| node.key == probe);
        let nodes: Vec<EptNode> = {
            let ledger = lock(&dataset.ledger);
            nodes
                .iter()
                .copied()
                .filter(|n| n.key != probe && !ledger.is_skipped(n.key))
                .collect()
        };
        let policy = dataset.policy();
        let locations = nodes
            .iter()
            .map(|node| policy.locate(EptUnit::Tile, node.key))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            dataset,
            held,
            nodes,
            sources,
            reads: Reads::new(
                sources,
                locations,
                ReadKind::Points,
                sources.settings().max_tile_bytes,
            )?,
        })
    }
}

impl<'d> Iterator for EptTiles<'d> {
    /// A tile fetched, or the error of one that may not be left out. What a
    /// server sent for it begins as a LAS file does, else it is an error of the
    /// run ([`Error::NotTheFile`], D163).
    type Item = Result<FetchedTile<'d>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        let left_out = |key| lock(&self.dataset.ledger).is_skipped(key);
        if let Some(node) = self.held.take()
            && !left_out(node.key)
        {
            return Some(Ok(FetchedTile {
                dataset: self.dataset,
                node,
                bytes: None,
            }));
        }
        loop {
            let (index, read) = self.reads.next()?;
            let Some(&node) = self.nodes.get(index) else {
                continue;
            };
            let fetched = self.dataset.fetched(self.sources, &node, Some(read));
            if let Some(fetched) = fetched.transpose() {
                return Some(fetched);
            }
        }
    }
}

impl EptDataset {
    /// The read of the tile of a node, for [`Units`](crate::Units); `None` for
    /// the probe tile, which is in memory.
    ///
    /// # Errors
    ///
    /// Those of opening the tile, a local one that is not there among them,
    /// which go to [`fetched`](Self::fetched) as the errors of its read do.
    pub fn read_of(
        &self,
        sources: &ByteSources,
        node: &EptNode,
    ) -> Result<Option<BatchRead>, Error> {
        if node.key == self.probe.node.key {
            return Ok(None);
        }
        let source = sources.open_unit(&self.policy().locate(EptUnit::Tile, node.key)?)?;
        let most = sources.settings().max_tile_bytes;
        Ok(Some(BatchRead::whole(source, ReadKind::Points, most)))
    }

    /// The tile of a node from what its read gave ([`read_of`](Self::read_of)),
    /// `None` for the probe tile, as [`EptTiles`] gives it: `None` for a tile
    /// that is left out (IO-17), by this call or before.
    ///
    /// # Errors
    ///
    /// Those of [`EptTiles`].
    pub fn fetched(
        &self,
        sources: &ByteSources,
        node: &EptNode,
        read: Option<Result<UnitBytes, Error>>,
    ) -> Result<Option<FetchedTile<'_>>, Error> {
        // Of a tile left out before, too: such an answer is of the run, as the
        // failure of a request is.
        let received = read.map(|read| {
            read.and_then(|bytes| (self.policy()).received(sources, EptUnit::Tile, node.key, bytes))
        });
        let bytes = match received.transpose() {
            Ok(bytes) => bytes,
            Err(error) => {
                self.leave_out(*node, advise(error))?;
                return Ok(None);
            }
        };
        if lock(&self.ledger).is_skipped(node.key) {
            return Ok(None);
        }
        Ok(Some(FetchedTile {
            dataset: self,
            node: *node,
            bytes,
        }))
    }
}

impl fmt::Debug for EptTiles<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EptTiles")
            .field("dataset", &self.dataset.location)
            .field("nodes", &self.nodes.len())
            .finish_non_exhaustive()
    }
}

/// The bytes of a tile, fetched and not looked at but for the first four: what
/// a coordinator thread hands to a thread that computes.
pub struct FetchedTile<'d> {
    dataset: &'d EptDataset,
    node: EptNode,
    /// `None` for the probe tile, which the dataset holds.
    bytes: Option<UnitBytes>,
}

impl<'d> FetchedTile<'d> {
    /// The node of the tile.
    pub fn node(&self) -> EptNode {
        self.node
    }

    /// Opens the tile, its chunk table included; `None` when it cannot be
    /// read and is left out (IO-17). What is tolerated in it joins the
    /// warnings of the dataset.
    ///
    /// # Errors
    ///
    /// Unless it may be missing, a tile that is not a readable LAS or LAZ
    /// file, or whose points do not have the attributes of the dataset.
    pub fn open(self) -> Result<Option<EptTile<'d>>, Error> {
        let Self {
            dataset,
            node,
            bytes,
        } = self;
        let file = match bytes {
            None => Arc::clone(&dataset.probe.file),
            Some(bytes) => {
                let size = bytes.len() as u64;
                let location = dataset.policy().locate(EptUnit::Tile, node.key)?;
                let opened = LasFile::open(Arc::new(MemorySource::of_unit(location, bytes)))
                    .and_then(|file| {
                        check_schema(&file, dataset.schema())?;
                        // The chunk table is in memory: what is wrong with it
                        // is known now, not after some of the points.
                        file.units()?;
                        Ok(file)
                    });
                match opened {
                    Ok(file) => {
                        lock(&dataset.ledger).measure(node.key.depth(), file.point_count(), size);
                        Arc::new(file)
                    }
                    Err(error) => {
                        dataset.leave_out(node, error)?;
                        return Ok(None);
                    }
                }
            }
        };
        dataset.examine(node, &file);
        Ok(Some(EptTile {
            dataset,
            node,
            file,
        }))
    }
}

impl fmt::Debug for FetchedTile<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchedTile")
            .field("node", &self.node)
            .field("bytes", &self.bytes.as_ref().map(|bytes| bytes.len()))
            .finish_non_exhaustive()
    }
}

/// A tile, open in memory. It holds the bytes of the tile; a read holds the
/// bytes of the LAZ chunks it decodes once more, and the points it was asked
/// for, first as records, then as columns. A tile may hold hundreds of points
/// a byte, so a caller that has a bound to keep reads it by ranges.
pub struct EptTile<'d> {
    dataset: &'d EptDataset,
    node: EptNode,
    file: Arc<LasFile>,
}

impl EptTile<'_> {
    /// Its node.
    pub fn node(&self) -> EptNode {
        self.node
    }

    /// The tile as a file.
    pub fn file(&self) -> &LasFile {
        &self.file
    }

    /// The points it holds, as its own header counts them.
    pub fn point_count(&self) -> u64 {
        self.file.point_count()
    }

    /// Prepares a selection of attributes for this tile, its coordinates read
    /// into the scales and offsets of the dataset (DM-14). A dataset gives one
    /// warning for all the tiles whose coordinates are rounded.
    pub fn select(&self, selection: &Selection) -> Selected {
        self.select_scaled(selection, self.dataset.schema().coordinates())
    }

    /// As [`select`](Self::select), with the coordinates read straight from
    /// the scales and offsets of the tile into `coordinates`, rounded once, for
    /// a caller that tests its region on them so: the nodes are then selected
    /// for them too ([`EptDataset::nodes_scaled`]). The engine does not use it
    /// for a chunk of other scales: it reads with [`select`](Self::select) and
    /// converts the points after the test of the region (D136, DM-14).
    pub fn select_scaled(&self, selection: &Selection, coordinates: [Scaling; 3]) -> Selected {
        let selected = self.file.select_scaled(selection, coordinates);
        if let Some(warning) = selected.warning() {
            self.dataset.warn(warning.clone());
        }
        selected
    }

    /// The points of the records `range`, in file order. The error of a tile
    /// that cannot be decoded is for [`leave_out`](Self::leave_out).
    ///
    /// A point that lies farther outside the cube of its node than the
    /// rounding of its writer and of this read explains shows that the
    /// hierarchy does not say where the points are. When a query left out
    /// nodes on its word ([`EptNode::others_left_out`]), the one that gave
    /// this node or any other of the dataset before, that is an error, since
    /// points of its region may be in one of them; else a warning of the
    /// dataset, and an error of the first query that leaves out nodes later
    /// ([`EptDataset::nodes`]). So a tile that is kept for several chunks is
    /// checked for each of them; the scale it is read into is held against the
    /// query it was opened for alone. A point that only the coarser scale of
    /// this tile explains is a warning (D132).
    ///
    /// # Errors
    ///
    /// Those of [`LasFile::read`]; [`Error::EptPlaces`] for a point outside
    /// its cube, or for a selection that moves points farther than the one its
    /// node was selected for, which [`leave_out`](Self::leave_out) gives back:
    /// it is no fault of this tile alone.
    pub fn read(&self, range: Range<u64>, selected: &Selected) -> Result<PointCloud, Error> {
        let to = selected.schema().coordinates();
        let chosen = self.dataset.slack(self.dataset.schema().coordinates(), to);
        if let Some(slack) = self.node.slack
            && (0..2).any(|axis| chosen[axis] as f32 > slack[axis])
        {
            return Err(self.misplaced(
                "its node was selected for points read into another scale: this one moves them \
                 farther, and nodes with points of the region may have been left out"
                    .to_owned(),
            ));
        }
        let cloud = self.file.read(range, selected)?;
        self.check_places(&cloud, chosen)?;
        Ok(cloud)
    }

    /// Checks that the points lie in the cube of the node, or as far outside
    /// as [`read`](Self::read) says; nodes are chosen for `chosen`.
    fn check_places(&self, cloud: &PointCloud, chosen: [f64; 2]) -> Result<(), Error> {
        let to = cloud.schema().coordinates();
        let own = self.dataset.slack(self.file.schema().coordinates(), to);
        let cube = self.dataset.info.cube();
        let near = self.node.key.reach(cube, chosen);
        let far = [0, 1].map(|axis| own[axis].max(chosen[axis]));
        let far = self.node.key.reach(cube, far);
        let mut rounded = false;
        for (axis, stored) in [cloud.x(), cloud.y()].into_iter().enumerate() {
            // The extremes say it all: a coordinate grows with its integer, or
            // falls with it.
            let ends = stored.iter().fold(None, |ends: Option<(i32, i32)>, &v| {
                Some(ends.map_or((v, v), |(low, high)| (low.min(v), high.max(v))))
            });
            let Some((low, high)) = ends else {
                return Ok(());
            };
            for at in [low, high].map(|v| to[axis].coordinate(v)) {
                let outside = |reach: &[f64; 4]| at < reach[axis] || at > reach[axis + 2];
                if outside(&far) {
                    let mut ledger = lock(&self.dataset.ledger);
                    let short = ledger.found_outside(self.node.key, true);
                    drop(ledger);
                    if short {
                        let cube = self.node.key.cube(cube);
                        return Err(self.misplaced(format!(
                            "it holds a point at {} {at}, outside the cube of its node, {} to \
                             {}: the hierarchy does not say where the points are, and a query of \
                             a region would miss some",
                            ["X", "Y"][axis],
                            cube[axis],
                            cube[axis + 3]
                        )));
                    }
                    return Ok(());
                }
                rounded |= outside(&near);
            }
        }
        if rounded {
            lock(&self.dataset.ledger).found_outside(self.node.key, false);
        }
        Ok(())
    }

    fn misplaced(&self, reason: String) -> Error {
        Error::EptPlaces {
            location: self.file.location().to_string(),
            reason,
        }
    }

    /// Every point of the tile, or `None` when it cannot be decoded and is
    /// left out (IO-17).
    ///
    /// # Errors
    ///
    /// Those of [`LasFile::read`], unless the tile may be missing; a
    /// coordinate that does not fit the scale and offset of the dataset.
    pub fn read_whole(&self, selection: &Selection) -> Result<Option<PointCloud>, Error> {
        self.whole(&self.select(selection))
    }

    /// As [`read_whole`](Self::read_whole), with a selection prepared for this
    /// tile, by [`select_scaled`](Self::select_scaled) for one.
    ///
    /// # Errors
    ///
    /// Those of [`read_whole`](Self::read_whole).
    pub fn whole(&self, selected: &Selected) -> Result<Option<PointCloud>, Error> {
        match self.read(0..self.point_count(), selected) {
            Ok(cloud) => Ok(Some(cloud)),
            Err(error) => {
                self.leave_out(error)?;
                Ok(None)
            }
        }
    }

    /// Leaves the tile out because of `error` (IO-17): lists it, with a
    /// warning. A caller that read some of its ranges drops their points,
    /// since the whole tile is listed as missing.
    ///
    /// # Errors
    ///
    /// `error` itself when the tile may not be missing, or when the error is
    /// not one of the tile.
    pub fn leave_out(&self, error: Error) -> Result<(), Error> {
        self.dataset.leave_out(self.node, error)
    }
}

impl fmt::Debug for EptTile<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EptTile")
            .field("node", &self.node)
            .field("file", &self.file.location())
            .finish_non_exhaustive()
    }
}

impl EptDataset {
    fn leave_out(&self, node: EptNode, error: Error) -> Result<(), Error> {
        let unit = self
            .policy()
            .skip(EptUnit::Tile, node.key, Some(node.points), error)?;
        lock(&self.ledger).skip(unit);
        Ok(())
    }

    pub(super) fn warn(&self, warning: Warning) {
        lock(&self.ledger).warn(warning);
    }

    /// Warns of what is odd in a tile, the first time it is opened: a tile
    /// that several chunks need is opened for each. The probe tile is opened
    /// with the dataset.
    pub(super) fn examine(&self, node: EptNode, file: &LasFile) {
        let mut ledger = lock(&self.ledger);
        if !ledger.examine(node.key) {
            return;
        }
        let mut warn = |kind| {
            ledger.warn(Warning {
                location: file.location().clone(),
                kind,
            });
        };
        if file.point_count() != node.points {
            warn(WarningKind::TileCountDiffers {
                listed: node.points,
                held: file.point_count(),
            });
        }
        // Bit 0 of the global encoding: adjusted standard time, else the
        // seconds of a week. The values are read as they are.
        let adjusted = |file: &LasFile| file.header().global_encoding() & 1 != 0;
        let timed = file.schema().find(canonical::GPS_TIME.name()).is_some();
        if timed && adjusted(file) != adjusted(&self.probe.file) {
            warn(WarningKind::GpsTimeTypeDiffers {
                adjusted: adjusted(file),
            });
        }
        for warning in file.warnings() {
            ledger.warn(warning);
        }
    }
}

/// That the points of a tile have the attributes of the dataset, in the same
/// order, stored the same way. Scales and offsets of coordinates may differ,
/// and so may descriptions, and the descriptors of opaque bytes, which hold
/// the extremes of each file: of these the type is compared, and of every
/// attribute the name in its file, which may be carried under a generated one
/// (DM-9, D125, D179). The flags need no look: they follow from the
/// point format as `ScannerChannel` does, which is an attribute.
fn check_schema(file: &LasFile, dataset: &Schema) -> Result<(), Error> {
    let refuse = |what: String| {
        Err(Error::UnsupportedLas {
            location: file.location().to_string(),
            reason: format!(
                "its points do not have the attributes of the probe tile of its dataset: {what}"
            ),
        })
    };
    let (own, expected) = (file.schema().attributes(), dataset.attributes());
    for (i, (a, b)) in own.iter().zip(expected).enumerate() {
        if a.name() != b.name() {
            return refuse(format!(
                "attribute {} is '{}', where that has '{}'",
                i + 1,
                a.name(),
                b.name()
            ));
        }
        if a.storage() != b.storage() {
            return refuse(format!(
                "'{}' is stored as {}, where that has {}",
                a.name(),
                a.storage(),
                b.storage()
            ));
        }
        if a.name_in_file() != b.name_in_file() {
            return refuse(format!(
                "'{}' is '{}' in its file, where that has '{}'",
                a.name(),
                a.name_in_file(),
                b.name_in_file()
            ));
        }
        // The type of LAS, of which `storage` gives the bytes alone.
        if let (Some(d), Some(e)) = (a.descriptor(), b.descriptor())
            && d[2] != e[2]
        {
            return refuse(format!(
                "'{}' has the extra-bytes type {}, where that has {}",
                a.name(),
                d[2],
                e[2]
            ));
        }
        let (s, t) = (a.scaling(), b.scaling());
        if i >= 3 && s != t {
            return refuse(format!(
                "'{}' has the scale {} and the offset {}, where that has {} and {}",
                a.name(),
                s.scale(),
                s.offset(),
                t.scale(),
                t.offset()
            ));
        }
    }
    if own.len() != expected.len() {
        return refuse(format!(
            "it has {} attributes, where that has {}",
            own.len(),
            expected.len()
        ));
    }
    Ok(())
}
