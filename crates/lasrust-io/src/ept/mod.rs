//! EPT datasets (5.7, IO-37 to IO-42): an octree of LAZ tiles under a
//! directory or a URL that holds an `ept.json`, read locally or over HTTP.
//!
//! [`EptDataset::open`] reads `ept.json` and the first hierarchy files, and
//! opens one probe tile, whose header gives the schema, the scales and the
//! offsets of the dataset (IO-38). [`EptDataset::nodes`] selects the nodes of
//! a region, reading the hierarchy of a remote dataset as far as the region
//! reaches and that of a local one whole (IO-39); [`EptDataset::tiles`] fetches their tiles, each whole; and an [`EptTile`]
//! reads its points as a LAZ file does, in the scales and offsets of the
//! dataset (IO-40).
//!
//! The points of a tile are given whole: which of them belong to a chunk is
//! for the engine to say, for every kind of source (DM-23, V2), and so is
//! what becomes of those outside the declared bounds (DM-24).
//!
//! A page or a tile that cannot be read fails the call, or is left out,
//! warned of and listed, as [`MissingUnits`] says (IO-17). What a server sends
//! in place of one, such as a sign-in page, ends the run
//! ([`Error::NotTheFile`]).
//!
//! [`EptDataset::nodes`] and [`EptDataset::tiles`] wait for the network when
//! the dataset is remote: they are for a coordinator thread (EN-19). Opening
//! and reading a tile that was fetched computes only.
//!
//! What a dataset holds: the pages read, 32 bytes a node, whose text is given
//! back once it was parsed (D135); the bytes of the probe tile; the list of the units left out, bounded, and
//! the key of each. While the hierarchy is read and listed, up to four times
//! that: 122 MB at the peak for a local dataset of 1,049,089 nodes, of which
//! 32 MB stay. What a read holds is said by [`EptTiles`] and [`EptTile`]. A
//! file of a dataset longer than [`MAX_INFO`], [`MAX_PAGE`] or, for a tile, the setting
//! [`HttpSettings::max_tile_bytes`](crate::HttpSettings) is not read, local or
//! remote (D109).
//!
//! What lasR does is read in `EPTio`
//! (`src/LASRreaders/EPTio.cpp` at `c16f7aa9`).

mod hierarchy;
mod info;
mod ledger;
mod reads;
mod tile;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lasrust_core::attribute::Scaling;
use lasrust_core::cloud::Header;
use lasrust_core::crs::Crs;
use lasrust_core::schema::Schema;

pub use hierarchy::{EptHierarchy, EptKey, EptNode, EptQuery, EptWalk, MAX_NODES, PageFault};
pub use info::{EptFault, EptInfo};
pub use ledger::{EptUnit, MAX_UNITS_NAMED, SkippedUnit, SkippedUnits};
pub use tile::{EptTile, EptTiles, FetchedTile};

use self::hierarchy::Step;
use self::ledger::Ledger;
use self::reads::Reads;
use crate::answer::{self, Asked};
use crate::batch::ReadKind;
use crate::error::{Error, guarded};
use crate::las::LasFile;
use crate::location::Location;
use crate::memory::MemorySource;
use crate::source::ByteSources;
use crate::units::UnitBytes;
use crate::warning::{Warning, WarningKind};

/// The longest `ept.json` that is read, in bytes. Real ones hold a few
/// thousand; the schema and the WKT are what may be long.
pub const MAX_INFO: u64 = 16 << 20;

/// The longest hierarchy file that is read, in bytes: some 1.5 million nodes
/// (D109).
pub const MAX_PAGE: u64 = 32 << 20;

/// How many pages of one depth are asked for together. Their locations are made
/// for these alone, since a page can name millions; more than are ever in
/// flight at once (IO-6).
const PAGES_AT_ONCE: usize = 4096;

/// The most tiles that the search for the probe tile tries: when so many in a
/// row, in the order of their keys, do not serve, the dataset is not opened
/// (D108). Behind a signature that expired, every one of thousands would be
/// refused, one request after another.
pub const MAX_PROBES: u32 = 16;

/// The most pages that the search for the probe tile reads, the root page
/// included, and the most that it leaves out: when it needs another page then,
/// the dataset is not opened (D157). Pages are read one after another here, and
/// a hierarchy can name millions that lead to no tile.
pub const MAX_PROBE_PAGES: u32 = 1000;
/// See [`MAX_PROBE_PAGES`].
pub const MAX_PROBE_PAGES_LEFT_OUT: u32 = 16;

/// What becomes of a run when a unit that a hierarchy lists is missing: it is
/// not there, may not be read, or is damaged (IO-17). Any other error ends the
/// run in both cases ([`Error::concerns_run`]), and so does an answer of a
/// server that does not even begin as the unit does (D163, D165).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MissingUnits {
    /// It fails, with the error of the unit.
    #[default]
    Fail,
    /// The unit is left out, with a warning, and listed
    /// ([`EptDataset::skipped`]): `--allow-missing`.
    Skip,
}

/// An EPT dataset, opened.
#[derive(Debug)]
pub struct EptDataset {
    location: Location,
    info: EptInfo,
    missing: MissingUnits,
    hierarchy: Mutex<EptHierarchy>,
    /// Why pages of a remote dataset are not there or are damaged, so that they are
    /// not asked for again for every chunk of a run that needs them.
    failed: Mutex<BTreeMap<EptKey, Error>>,
    probe: Probe,
    crs: Option<Crs>,
    ledger: Mutex<Ledger>,
}

/// The probe tile, whose bytes stay in memory (IO-38).
#[derive(Debug)]
struct Probe {
    node: EptNode,
    file: Arc<LasFile>,
    bytes: u64,
}

impl EptInfo {
    /// Reads the `ept.json` at a location, and nothing else.
    ///
    /// # Errors
    ///
    /// A file that cannot be read; those of [`parse`](Self::parse).
    pub fn read(sources: &ByteSources, location: &Location) -> Result<Self, Error> {
        let source = sources.open(location)?;
        let bytes = source.read_all_metadata(MAX_INFO)?;
        // Parsed below, or refused: it is not kept in either case (D135).
        sources.forget_metadata(&source);
        if location.is_remote()
            && let Some(reason) = answer::foreign(Asked::EptInfo, &bytes, Some(bytes.len() as u64))
        {
            return Err(Error::InvalidEpt {
                location: location.to_string(),
                reason,
            });
        }
        Self::parse(&bytes).map_err(|fault| {
            let location = location.to_string();
            match fault {
                EptFault::Invalid(reason) => Error::InvalidEpt { location, reason },
                EptFault::Unsupported(reason) => Error::UnsupportedEpt { location, reason },
            }
        })
    }
}

impl EptDataset {
    /// Opens the dataset of the `ept.json` at a location. The locations of
    /// its files follow from that of `ept.json` and take its query string
    /// (IO-3, IO-41).
    ///
    /// This reads `ept.json`, the root page and the probe tile: the tile of
    /// the lowest key, by depth, then X, Y and Z, among those that hold
    /// points and can be opened (D21). A tile that is not there or is no
    /// readable file is passed over; whether it may be missing is asked when
    /// it is read. The search ends with an error once [`MAX_PROBES`] tiles in
    /// a row did not serve: the first ones, by key, that the hierarchy counts
    /// points in, whatever pages lie between them, since the first that serves
    /// is the probe tile. A tile that opens and holds no point is one of them;
    /// a tile listed in two pages is one tile. Nor does it ask for another page
    /// once it read [`MAX_PROBE_PAGES`], or left out
    /// [`MAX_PROBE_PAGES_LEFT_OUT`]. A failure that may pass, such as a server
    /// that does not answer after the retries, is an error whatever `missing`
    /// says, and so is an answer that is no tile or page at all
    /// ([`Error::NotTheFile`]): which tile gives the schema and the scales
    /// must not depend on it.
    ///
    /// # Errors
    ///
    /// An `ept.json` that cannot be read or is refused ([`EptInfo::parse`]);
    /// a root page that cannot be read, whatever `missing` says (IO-17);
    /// another page that lies on the way to the probe tile, unless it may be
    /// missing; no tile with points that can be opened, or none before the
    /// search met one of its limits, of tiles or of pages
    /// ([`Error::InvalidEpt`], D108, D157); [`Error::EptTooLarge`] when the
    /// pages on the way list more than [`MAX_NODES`] nodes (D147); and any error
    /// of the run ([`Error::concerns_run`]): it was cancelled, or the error
    /// leaves open whether the data is there (IO-17, D145, D149, D162, D163,
    /// D165, D171). None of them is a missing unit.
    pub fn open(
        sources: &ByteSources,
        location: &Location,
        missing: MissingUnits,
    ) -> Result<Self, Error> {
        Self::open_unless_empty(sources, location, missing)?.ok_or_else(|| Error::InvalidEpt {
            location: location.to_string(),
            reason: "it holds no point: its hierarchy lists no tile with points".to_owned(),
        })
    }

    /// As [`open`](Self::open), for the catalog: `None` for a dataset that
    /// holds no point (IO-44), all of whose hierarchy was read and lists no
    /// tile with points, and whose `ept.json` counts none or does not count.
    ///
    /// # Errors
    ///
    /// Those of [`open`](Self::open).
    pub(crate) fn open_unless_empty(
        sources: &ByteSources,
        location: &Location,
        missing: MissingUnits,
    ) -> Result<Option<Self>, Error> {
        let info = EptInfo::read(sources, location)?;
        let mut ledger = Ledger::default();
        for &field in info.ignored() {
            ledger.warn(Warning {
                location: location.clone(),
                kind: WarningKind::EptFieldIgnored { field },
            });
        }
        let mut hierarchy = EptHierarchy::new(info.cube());
        let policy = Policy { location, missing };
        let Some(probe) = find_probe(sources, &policy, &mut hierarchy, &mut ledger)? else {
            return match info.point_count() {
                None | Some(0) => Ok(None),
                Some(declared) => Err(Error::InvalidEpt {
                    location: location.to_string(),
                    reason: format!(
                        "it counts {declared} points, and its hierarchy lists no tile with points"
                    ),
                }),
            };
        };
        if info.point_count() == Some(0) {
            // A tile with points was opened: the count is wrong (D151).
            ledger.warn(Warning {
                location: location.clone(),
                kind: WarningKind::EptFieldIgnored { field: "points" },
            });
        }
        ledger.measure(
            probe.node.key.depth(),
            probe.file.point_count(),
            probe.bytes,
        );
        let crs = info.crs(probe.file.crs()?);
        if let Some(length) = crs.as_ref().and_then(Crs::unparsed_wkt) {
            ledger.warn(Warning {
                location: location.clone(),
                kind: WarningKind::WktNotParsed {
                    feature: None,
                    length: length as u64,
                },
            });
        }
        let dataset = Self {
            location: location.clone(),
            info,
            missing,
            hierarchy: Mutex::new(hierarchy),
            failed: Mutex::default(),
            probe,
            crs,
            ledger: Mutex::new(ledger),
        };
        // The catalog gives what is wrong with the probe tile (IO-47), which is
        // whole in memory: its extended records and its chunk table too. When
        // they cannot be read, who reads them gets the error.
        let Probe { node, file, .. } = &dataset.probe;
        let _ = (file.extended_records(), file.units());
        dataset.examine(*node, file);
        Ok(Some(dataset))
    }

    /// Where its `ept.json` is.
    pub fn location(&self) -> &Location {
        &self.location
    }

    /// What `ept.json` declares: the bounds and the point count of the
    /// dataset (IO-42).
    pub fn info(&self) -> &EptInfo {
        &self.info
    }

    /// The schema of its points, with their scales and offsets: that of the
    /// probe tile (IO-38).
    pub fn schema(&self) -> &Schema {
        self.probe.file.schema()
    }

    /// The probe tile: its node, and the file, whose point format and records
    /// are those of the dataset (IO-38).
    pub fn probe(&self) -> (EptNode, &LasFile) {
        (self.probe.node, &self.probe.file)
    }

    /// Its CRS (DM-35): that of `ept.json`, or of the probe tile.
    pub fn crs(&self) -> Option<&Crs> {
        self.crs.as_ref()
    }

    /// The header fields a writer needs (DM-8), those of the probe tile,
    /// without its GUID and file source ID: a file written from a dataset is
    /// made of many files (D16).
    ///
    /// # Errors
    ///
    /// Those of [`LasFile::cloud_header`].
    pub fn cloud_header(&self) -> Result<Header, Error> {
        let mut header = self.probe.file.cloud_header()?;
        header.guid = Default::default();
        header.file_source_id = 0;
        Ok(header)
    }

    /// The nodes that a query selects, in the order of their keys, by depth,
    /// then X, Y and Z (FX-16), each once. Reads the hierarchy files that the
    /// query reaches and that were not read yet, those of one depth together.
    ///
    /// The region is tested on the points as they are read, so the nodes given
    /// are those that may hold a point that lies in it then: a little more
    /// than those whose cube touches it. A cube is taken larger by half a step
    /// of the scales of the dataset, by which a writer that finds the node of a
    /// point before it rounds the coordinates may leave it outside, and by half
    /// a step of the scales the points are read into, by which reading may move
    /// it on (D131); and without end on the sides of the root cube, beyond
    /// which a point is in the nearest node. The scale of a tile is not known
    /// before it is read: of one coarser than the probe tile, whose writer
    /// rounded so, a point at the edge of a region may still be lost, of which
    /// a tile that is read warns.
    ///
    /// The hierarchy of a local dataset is read whole first, whatever the
    /// query. Once every page is known, here or for a remote dataset whose
    /// queries reached them all, its points are counted against those that
    /// `ept.json` declares; a difference is a warning (D133). Of a remote
    /// dataset, a tile that a page not read leaves out is missed in silence.
    ///
    /// # Errors
    ///
    /// A page that cannot be read, unless it may be missing. Errors of the run
    /// ([`Error::concerns_run`]), whatever may be missing:
    ///
    /// - the run was cancelled, or the error leaves open whether the data is
    ///   there, such as that of a server that still fails after the retries
    ///   (IO-17, D145, D149, D162), or that of an answer that is no page at all
    ///   ([`Error::NotTheFile`], D165);
    /// - [`Error::EptTooLarge`] when the pages list more than [`MAX_NODES`]
    ///   nodes. Every later call gives it too, whatever its query: one call at
    ///   a time reads the hierarchy, and no other answers meanwhile (D159);
    /// - [`Error::EptPlaces`] when the query leaves out nodes by their cubes and
    ///   a tile read before holds points outside its own (D132), which
    ///   [`EptTile::read`] says too when the tile is read later.
    ///
    /// Of a remote dataset, a page that the query does not reach is not read,
    /// and what is wrong with it not known.
    pub fn nodes(&self, sources: &ByteSources, query: &EptQuery) -> Result<Vec<EptNode>, Error> {
        self.nodes_scaled(sources, query, self.schema().coordinates())
    }

    /// As [`nodes`](Self::nodes), for a caller that reads the points straight
    /// into the scales and offsets `coordinates` ([`EptTile::select_scaled`])
    /// and tests the region on them there. The engine does not, not for a
    /// chunk of other scales either: it reads into those of the dataset, tests
    /// the region, and converts the points afterwards (D136, DM-14). Tested
    /// once converted, points at the edge of a region can be in none of the
    /// nodes that [`nodes`](Self::nodes) gives.
    ///
    /// # Errors
    ///
    /// Those of [`nodes`](Self::nodes).
    pub fn nodes_scaled(
        &self,
        sources: &ByteSources,
        query: &EptQuery,
        coordinates: [Scaling; 3],
    ) -> Result<Vec<EptNode>, Error> {
        let slack = self.slack(self.schema().coordinates(), coordinates);
        // Held to the end: another query waits, and is refused if this one
        // finds the hierarchy too large.
        let mut hierarchy = lock(&self.hierarchy);
        if let Some(fault) = hierarchy.refused() {
            return Err(self.policy().page_fault(EptKey::ROOT, fault));
        }
        self.count(&mut hierarchy);
        if !self.location.is_remote() && !hierarchy.is_whole() {
            let mut all = hierarchy.walk(EptQuery::default());
            self.fetch_pages(sources, &mut all)?;
            self.count(&mut hierarchy);
        }
        let mut walk = hierarchy.walk_within(*query, slack);
        self.fetch_pages(sources, &mut walk)?;
        // Asked of the walk: a query may leave out every node.
        if walk.others_left_out()
            && let Some(key) = lock(&self.ledger).ask_part()
        {
            return Err(Error::EptPlaces {
                location: self.policy().locate(EptUnit::Tile, key)?.to_string(),
                reason: "it was read before, and holds points outside the cube of its node: the \
                         hierarchy does not say where the points are, and this query of a \
                         region would miss some"
                    .to_owned(),
            });
        }
        let nodes = walk.finish();
        self.count(&mut hierarchy);
        Ok(nodes)
    }

    /// Reads the pages that a walk needs and were not read yet.
    fn fetch_pages(&self, sources: &ByteSources, walk: &mut EptWalk<'_>) -> Result<(), Error> {
        let policy = self.policy();
        loop {
            let wanted = walk.wanted();
            if wanted.is_empty() {
                return Ok(());
            }
            let failed = {
                let failed = lock(&self.failed);
                wanted.iter().find_map(|key| failed.get(key)?.of_object())
            };
            if let Some(error) = failed {
                return Err(error);
            }
            for wanted in wanted.chunks(PAGES_AT_ONCE) {
                let locations = wanted
                    .iter()
                    .map(|&key| policy.locate(EptUnit::Page, key))
                    .collect::<Result<Vec<_>, _>>()?;
                let mut reads = Reads::new(sources, locations, ReadKind::Metadata, MAX_PAGE)?;
                while let Some((index, read)) = reads.next() {
                    let Some(&key) = wanted.get(index) else {
                        continue;
                    };
                    let taken = read
                        .and_then(|bytes| policy.received(sources, EptUnit::Page, key, bytes))
                        .and_then(|bytes| {
                            walk.page(key, &bytes)
                                .map_err(|fault| policy.refused_page(sources, key, &bytes, fault))
                        });
                    policy.forget_page(sources, key)?;
                    let Err(error) = taken else {
                        continue;
                    };
                    match policy.skip(EptUnit::Page, key, None, error) {
                        Ok(skipped) => {
                            walk.leave_out(key);
                            lock(&self.ledger).skip(skipped);
                        }
                        Err(error) => {
                            // A file of this machine may be put right meanwhile.
                            if self.location.is_remote()
                                && let Some(error) = error.of_object()
                            {
                                lock(&self.failed).insert(key, error);
                            }
                            forget_pages(sources, &policy, wanted, reads)?;
                            return Err(error);
                        }
                    }
                }
            }
        }
    }

    /// Fetches the tiles of nodes that [`nodes`](Self::nodes) gave, each
    /// whole and in one request (IO-40), but for the probe tile, which is in
    /// memory, and the tiles left out before. The reads of a remote
    /// dataset all start now.
    ///
    /// # Errors
    ///
    /// A location that cannot be read at all: a remote one in a build
    /// without network access; a node that this dataset, as it was opened, did
    /// not give.
    pub fn tiles<'d>(
        &'d self,
        sources: &'d ByteSources,
        nodes: &[EptNode],
    ) -> Result<EptTiles<'d>, Error> {
        if let Some(node) = nodes.iter().find(|node| node.of != self.probe.node.of) {
            return Err(Error::InvalidEpt {
                location: self.location.to_string(),
                reason: format!("the node {} was selected from another dataset", node.key),
            });
        }
        EptTiles::new(self, sources, nodes)
    }

    /// The bytes of the tile of a node, estimated from its points and the
    /// bytes a point took in the tiles opened so far at its depth, or at the
    /// nearest (IO-42).
    pub fn estimated_bytes(&self, node: &EptNode) -> u64 {
        // The probe tile was opened, and holds points.
        lock(&self.ledger).estimate(node).unwrap_or(0)
    }

    /// What was tolerated so far: in `ept.json`, in the tiles opened, and
    /// the units left out. At most
    /// [`MAX_WARNINGS_PER_KIND`](crate::MAX_WARNINGS_PER_KIND) of a kind over
    /// the whole dataset, then a count of the others of that kind.
    pub fn warnings(&self) -> Vec<Warning> {
        let ledger = lock(&self.ledger);
        let mut warnings = ledger.kept().to_vec();
        warnings.extend(ledger.totals(&self.location));
        warnings
    }

    /// The first part of [`warnings`](Self::warnings), those kept, which only
    /// grow at their end.
    pub(crate) fn kept_warnings(&self) -> Vec<Warning> {
        lock(&self.ledger).kept().to_vec()
    }

    /// The last part of [`warnings`](Self::warnings), what is counted, which
    /// changes as tiles are read.
    pub(crate) fn warning_totals(&self) -> Vec<Warning> {
        lock(&self.ledger).totals(&self.location)
    }

    /// The units left out so far (IO-17): of the pages and of the tiles the
    /// first [`MAX_UNITS_NAMED`], with the number of the others.
    pub fn skipped(&self) -> SkippedUnits {
        lock(&self.ledger).skipped()
    }

    /// Whether the tile of a node was left out, named in
    /// [`skipped`](Self::skipped) or only counted there. [`EptTiles`] gives no
    /// such tile from then on, the probe tile included, so that what is read
    /// for the node's query lacks its points; a chunk that was given the tile
    /// before keeps it.
    pub fn is_left_out(&self, node: &EptNode) -> bool {
        lock(&self.ledger).is_skipped(node.key)
    }

    fn policy(&self) -> Policy<'_> {
        Policy {
            location: &self.location,
            missing: self.missing,
        }
    }

    /// Counts the points of the hierarchy against `points` of `ept.json`,
    /// once, when every page has been read (D133).
    fn count(&self, hierarchy: &mut EptHierarchy) {
        if let Some(listed) = hierarchy.total()
            && let Some(declared) = self.info.point_count()
            && listed != declared
        {
            self.warn(Warning {
                location: self.location.clone(),
                kind: WarningKind::EptCountDiffers { listed, declared },
            });
        }
    }

    /// How far outside the cube of their node, along X and Y, points may lie
    /// whose writer rounded them to the scales `own` after it found the node,
    /// and that are read into the scales `to`: half a step of each, and what
    /// the rounding of the coordinates and of the cubes may add up to.
    fn slack(&self, own: [Scaling; 3], to: [Scaling; 3]) -> [f64; 2] {
        let cube = self.info.cube();
        [0, 1].map(|axis| {
            let (own, to) = (own[axis], to[axis]);
            let far = [cube[axis], cube[axis + 3], own.offset(), to.offset()];
            let far = far.iter().fold(0.0, |m: f64, v| m.max(v.abs()));
            (own.scale().abs() + to.scale().abs()) / 2.0 + 8.0 * f64::EPSILON * far
        })
    }
}

/// What becomes of the units of a dataset that cannot be read.
struct Policy<'a> {
    location: &'a Location,
    missing: MissingUnits,
}

impl Policy<'_> {
    /// Where a unit is (IO-41).
    fn locate(&self, unit: EptUnit, key: EptKey) -> Result<Location, Error> {
        self.location.resolve(&match unit {
            EptUnit::Page => format!("ept-hierarchy/{key}.json"),
            EptUnit::Tile => format!("ept-data/{key}.laz"),
        })
    }

    /// The bytes read for a unit, when they may be looked at as the unit: what
    /// a server sent must begin as one, else it is an answer to something else,
    /// which says nothing of the unit and ends the run (D163, D165). It is not
    /// kept, so that the page is asked for again when it is read again; of the
    /// pages asked for with it [`forget_pages`] takes care. A file
    /// of this machine is what it holds: whatever is wrong with it, it is a
    /// damaged unit.
    fn received(
        &self,
        sources: &ByteSources,
        unit: EptUnit,
        key: EptKey,
        bytes: UnitBytes,
    ) -> Result<UnitBytes, Error> {
        if !self.location.is_remote() {
            return Ok(bytes);
        }
        let asked = match unit {
            EptUnit::Tile => Asked::Las,
            EptUnit::Page => Asked::EptPage,
        };
        match answer::foreign(asked, &bytes, Some(bytes.len() as u64)) {
            None => Ok(bytes),
            Some(reason) => Err(self.not_the_file(sources, unit, key, reason)?),
        }
    }

    /// The error of a page whose bytes were refused with `fault`. One that a
    /// server sent and that names no node at all is no damaged page (D171).
    fn refused_page(
        &self,
        sources: &ByteSources,
        key: EptKey,
        bytes: &[u8],
        fault: PageFault,
    ) -> Error {
        if self.location.is_remote()
            && matches!(fault, PageFault::Invalid(_))
            && let Some(reason) = answer::names_no_node(bytes)
        {
            return self
                .not_the_file(sources, EptUnit::Page, key, reason)
                .unwrap_or_else(|error| error);
        }
        self.page_fault(key, fault)
    }

    /// The error of what a server sent in place of a unit, which is not kept.
    fn not_the_file(
        &self,
        sources: &ByteSources,
        unit: EptUnit,
        key: EptKey,
        reason: String,
    ) -> Result<Error, Error> {
        let location = self.locate(unit, key)?;
        sources.forget_metadata(&sources.open(&location)?);
        Ok(Error::NotTheFile {
            location: location.to_string(),
            reason,
        })
    }

    /// Gives back the text of a page once it was parsed or refused (D135): the
    /// nodes that it lists are kept, and it is not asked for again.
    fn forget_page(&self, sources: &ByteSources, key: EptKey) -> Result<(), Error> {
        if self.location.is_remote() {
            let page = self.locate(EptUnit::Page, key)?;
            sources.forget_metadata(&sources.open(&page)?);
        }
        Ok(())
    }

    fn page_fault(&self, key: EptKey, fault: PageFault) -> Error {
        let reason = match fault {
            PageFault::Invalid(reason) => reason,
            PageFault::TooLarge(reason) => {
                return Error::EptTooLarge {
                    location: self.location.to_string(),
                    reason,
                };
            }
        };
        Error::InvalidEpt {
            location: self
                .locate(EptUnit::Page, key)
                .unwrap_or_else(|_| self.location.clone())
                .to_string(),
            reason,
        }
    }

    /// The unit to list, when it may be left out; else its error again. The
    /// root page never may, nor may a unit whose error is not its own: it is
    /// of the run ([`Error::concerns_run`], D145), or of the dataset, such as a
    /// coordinate that does not fit the scale it is read into (DM-14).
    fn skip(
        &self,
        unit: EptUnit,
        key: EptKey,
        points: Option<u64>,
        error: Error,
    ) -> Result<SkippedUnit, Error> {
        let own = matches!(
            error,
            Error::File { .. }
                | Error::Request { .. }
                | Error::InvalidLas { .. }
                | Error::UnsupportedLas { .. }
                | Error::InvalidEpt { .. }
        );
        let root = unit == EptUnit::Page && key == EptKey::ROOT;
        if self.missing == MissingUnits::Fail || root || !own || error.concerns_run() {
            return Err(error);
        }
        Ok(SkippedUnit {
            location: self.locate(unit, key)?,
            unit,
            key,
            points,
            reason: error.to_string(),
        })
    }
}

/// Lets go of the pages `wanted` that were asked for together, when the error of
/// one ends the query: a server that sent something else for one may have sent
/// it for the others, and what the I/O scheduler keeps would be given to a
/// later query as if it came then. Nothing is waited for: once `reads` is
/// dropped, those not yet sent are withdrawn, and what those in flight bring is
/// not kept (IO-11).
fn forget_pages(
    sources: &ByteSources,
    policy: &Policy<'_>,
    wanted: &[EptKey],
    reads: Reads<'_>,
) -> Result<(), Error> {
    // Before what is kept is forgotten: a page that arrived in between would
    // be kept after all. No test holds this order.
    drop(reads);
    for &key in wanted {
        policy.forget_page(sources, key)?;
    }
    Ok(())
}

/// Names the setting to raise in the error of a tile that is too long.
fn advise(error: Error) -> Error {
    error.advising("the setting max_tile_bytes allows longer tiles")
}

/// Whether a unit that failed so would fail again: it is not there, may not be
/// read, or its bytes are not what they should be. Any other failure may pass,
/// or is of the run (IO-17, D145, D149, D162, D163, D165), which another unit
/// would meet too.
fn is_lasting(error: &Error) -> bool {
    let of_a_unit = matches!(
        error,
        Error::Request { .. }
            | Error::File { .. }
            | Error::InvalidLas { .. }
            | Error::UnsupportedLas { .. }
            | Error::InvalidEpt { .. }
    );
    of_a_unit && !error.concerns_run()
}

/// Finds the probe tile, as [`EptDataset::open`] says; `None` when every page
/// was read and none counts points in a tile.
fn find_probe(
    sources: &ByteSources,
    policy: &Policy<'_>,
    hierarchy: &mut EptHierarchy,
    ledger: &mut Ledger,
) -> Result<Option<Probe>, Error> {
    let mut search = hierarchy.search();
    let (mut tried, mut last, mut first_failure) = (0u32, None, None);
    // The pages read, those left out, and the limit of them that was met.
    let (mut pages, mut left_out, mut limit) = (0u32, 0u32, None);
    while let Some(step) = search.step() {
        match step {
            Step::Page(_) if pages == MAX_PROBE_PAGES => {
                limit = Some(format!(
                    "in {pages} pages of its hierarchy, the most that the search reads"
                ));
                break;
            }
            Step::Page(_) if left_out == MAX_PROBE_PAGES_LEFT_OUT => {
                limit = Some(format!(
                    "before {left_out} pages of its hierarchy had to be left out, the most that \
                     the search passes over"
                ));
                break;
            }
            Step::Page(key) => {
                let read = sources
                    .open_unit(&policy.locate(EptUnit::Page, key)?)
                    .and_then(|source| source.read_all_metadata(MAX_PAGE))
                    .and_then(|bytes| policy.received(sources, EptUnit::Page, key, bytes.into()))
                    .and_then(|bytes| {
                        search
                            .page(key, &bytes)
                            .map_err(|fault| policy.refused_page(sources, key, &bytes, fault))
                    });
                policy.forget_page(sources, key)?;
                match read {
                    Ok(()) => pages += 1,
                    Err(error) if is_lasting(&error) => {
                        ledger.skip(policy.skip(EptUnit::Page, key, None, error)?);
                        search.leave_out(key);
                        left_out += 1;
                    }
                    Err(error) => return Err(error),
                }
            }
            // Listed in two pages, and tried.
            Step::Node(node) if last == Some(node.key) => {}
            Step::Node(node) => {
                (tried, last) = (tried + 1, Some(node.key));
                let location = policy.locate(EptUnit::Tile, node.key)?;
                let opened = sources
                    .open_unit(&location)
                    .and_then(|source| source.read_all(sources.settings().max_tile_bytes))
                    .map_err(advise)
                    .and_then(|bytes| {
                        let size = bytes.len() as u64;
                        // At the location of the tile: what a server sent is
                        // told from a damaged file there (D163).
                        let source = Arc::new(MemorySource::new(location.clone(), bytes));
                        Ok((guarded(&location, || LasFile::open(source))?, size))
                    });
                match opened {
                    Ok((file, bytes)) if file.point_count() > 0 => {
                        return Ok(Some(Probe {
                            node,
                            file: Arc::new(file),
                            bytes,
                        }));
                    }
                    Ok(_) => {}
                    Err(error) if is_lasting(&error) => {
                        first_failure.get_or_insert(error);
                    }
                    Err(error) => return Err(error),
                }
                if tried == MAX_PROBES {
                    break;
                }
            }
        }
    }
    // Empty only when every page was read: not when a limit ended the search
    // (D157), nor when a page was left out.
    if tried == 0 && limit.is_none() && ledger.skipped().is_empty() {
        return Ok(None);
    }
    let gives = "gives the schema of its points";
    let mut reason = match (limit, tried) {
        (Some(limit), _) => {
            format!("no tile that {gives} was found {limit}; the dataset may be sound")
        }
        (None, 0) => {
            "the pages of its hierarchy that were read list no tile with points".to_owned()
        }
        (None, MAX_PROBES) => format!(
            "none of the first {tried} tiles that its hierarchy lists with points, after which \
             the search ends, {gives}"
        ),
        (None, _) => {
            format!("none of the {tried} tiles that its hierarchy lists with points {gives}")
        }
    };
    if let Some(error) = first_failure {
        reason += &format!("; the first that could not be opened: {error}");
    }
    let skipped = ledger.skipped();
    if let Some(first) = skipped.named.first() {
        reason += &format!(
            "; pages of it that were left out: {}, the first because: {}",
            skipped.count(),
            first.reason
        );
    }
    Err(Error::InvalidEpt {
        location: policy.location.to_string(),
        reason,
    })
}

/// A lock whose holder panicked guards what it did: a page or a line of a
/// list, whole or absent.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Failure;
    use crate::location::Url;

    /// A hierarchy that is too large is no fault of the page that shows it:
    /// the page is not left out, and the search for the probe tile ends.
    #[test]
    fn a_hierarchy_that_is_too_large_is_no_missing_page() {
        let location = Location::local("d/ept.json");
        let policy = Policy {
            location: &location,
            missing: MissingUnits::Skip,
        };
        let key = EptKey::new(1, 0, 0, 0).unwrap();
        let error = policy.page_fault(key, PageFault::TooLarge("too large".to_owned()));
        assert!(!is_lasting(&error));
        let error = policy.skip(EptUnit::Page, key, None, error).unwrap_err();
        assert!(matches!(error, Error::EptTooLarge { .. }), "{error}");
        assert!(error.to_string().contains("d/ept.json"), "{error}");
        // It ends the run (D159).
        assert!(error.concerns_run() && !error.ended_run());
        let error = policy.page_fault(key, PageFault::Invalid("bad".to_owned()));
        assert!(is_lasting(&error));
        policy.skip(EptUnit::Page, key, None, error).unwrap();
    }

    /// The end of the run, by a cancel or by a panic of the scheduler, is no
    /// fault of a unit, nor is any other error of the run (IO-17): the unit is
    /// not left out, nor passed over in the search for the probe tile.
    #[test]
    fn a_run_that_ended_leaves_no_unit_out() {
        let location = Location::local("d/ept.json");
        let policy = Policy {
            location: &location,
            missing: MissingUnits::Skip,
        };
        let url = || Box::new(Url::parse("https://h.example/ept.json").unwrap());
        let key = EptKey::new(1, 0, 0, 0).unwrap();
        let failed = |failure| Error::Request {
            url: url(),
            range: None,
            failure,
            cause: "refused".to_owned(),
        };
        let local = |kind: std::io::ErrorKind| Error::File {
            path: "d/ept-data/1-0-0-0.laz".into(),
            range: None,
            error: kind.into(),
        };
        for unit in [EptUnit::Page, EptUnit::Tile] {
            for ended in [
                Error::Cancelled {
                    url: url(),
                    range: None,
                },
                Error::SchedulerPanicked {
                    url: url(),
                    range: None,
                    message: "a panic".to_owned(),
                },
            ] {
                assert!(!is_lasting(&ended));
                let error = policy.skip(unit, key, None, ended).unwrap_err();
                assert!(error.ended_run(), "{error}");
            }
            // S3 refuses the credentials (D145), a server fails after the
            // retries (D149), a signed link has expired (D154), no descriptor
            // is left (D162): of every unit.
            for of_the_run in [
                failed(Failure::Access),
                failed(Failure::Throttled),
                failed(Failure::Timeout),
                failed(Failure::Empty),
                failed(Failure::Final),
                local(std::io::ErrorKind::Other),
            ] {
                assert!(!is_lasting(&of_the_run), "{of_the_run}");
                assert!(policy.skip(unit, key, None, of_the_run).is_err());
            }
            for of_the_unit in [
                failed(Failure::Refused),
                failed(Failure::NotFound),
                failed(Failure::TooLong),
                local(std::io::ErrorKind::NotFound),
                local(std::io::ErrorKind::NotADirectory),
            ] {
                assert!(is_lasting(&of_the_unit), "{of_the_unit}");
                let skipped = policy.skip(unit, key, None, of_the_unit).unwrap();
                assert_eq!(skipped.key, key);
            }
        }
    }

    /// The maximum of the hierarchy (D147) over HTTP, with a maximum near what
    /// the synthetic dataset has: a hierarchy of 8,388,609 nodes is 130 MB of
    /// text or so. A query that reads the page that passes it fails, whatever
    /// may be missing, with nothing listed; from then on every query does, also
    /// one that reaches known pages alone and was answered before (D159). So
    /// with the search for the probe tile.
    #[cfg(feature = "remote")]
    #[test]
    fn a_remote_hierarchy_that_is_too_large_is_refused() {
        use std::sync::atomic::{AtomicBool, Ordering};

        use lasrust_core::grid::BoundingBox;

        use crate::http::test_server::TestServer;
        use crate::{Environment, HttpSettings};

        const PAGE: &str = "/ept-hierarchy/1-1-0-0.json";
        let server = TestServer::start();
        server.serve_dir(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/synthetic/pdrf6/ept"
        ));
        let location = Location::parse(&server.url("/ept.json?sig=S3CR3T")).unwrap();
        let is_too_large = |error: Error, listed: usize, most: usize| {
            assert!(matches!(error, Error::EptTooLarge { .. }), "{error}");
            let text = error.to_string();
            assert!(text.contains("/ept.json: its hierarchy is"), "{text}");
            assert!(text.contains(&format!(" {listed} nodes")), "{text}");
            assert!(text.contains(&format!("at most {most} are")), "{text}");
            assert!(!text.contains("S3CR3T"), "{text}");
        };
        let everything = EptQuery::default();
        for missing in [MissingUnits::Fail, MissingUnits::Skip] {
            let sources = ByteSources::new(HttpSettings::default(), Environment::default());
            let open = || EptDataset::open(&sources, &location, missing).unwrap();
            let ept = open();
            let root = lock(&ept.hierarchy).listed;
            let all = root + 4;
            // Of the west of the dataset, which the other page is not in.
            let (x, y) = (500_000.0, 4_400_000.0);
            let west = EptQuery {
                region: Some(BoundingBox::new(x, y, x + 31.0, y + 64.0).unwrap()),
                depth: None,
            };
            lock(&ept.hierarchy).most = all - 1;
            assert!(!ept.nodes(&sources, &west).unwrap().is_empty());
            for query in [&everything, &west, &everything, &west] {
                let error = ept.nodes(&sources, query).unwrap_err();
                is_too_large(error, all, all - 1);
                assert!(ept.skipped().is_empty() && ept.warnings().is_empty());
            }
            let asked = server.seen().iter().filter(|s| s.path() == PAGE).count();
            // Once an opening, of which each turn makes four that read it: its
            // text was given back (D135).
            assert_eq!(asked, 1 + 4 * usize::from(missing == MissingUnits::Skip));
            // Found by the first query: the west is not answered either.
            let ept = open();
            lock(&ept.hierarchy).most = all - 1;
            is_too_large(ept.nodes(&sources, &everything).unwrap_err(), all, all - 1);
            is_too_large(ept.nodes(&sources, &west).unwrap_err(), all, all - 1);
            // From several threads: once one was refused, no call that starts
            // later is answered.
            let ept = open();
            lock(&ept.hierarchy).most = all - 1;
            let refused = AtomicBool::new(false);
            std::thread::scope(|scope| {
                for thread in 0..4 {
                    let (ept, sources, refused) = (&ept, &sources, &refused);
                    let west = &west;
                    scope.spawn(move || {
                        for turn in 0..50 {
                            let whole = (thread + turn) % 4 == 3;
                            let query = if whole { &everything } else { west };
                            let before = refused.load(Ordering::SeqCst);
                            match ept.nodes(sources, query) {
                                Ok(_) => assert!(!before && !whole),
                                Err(error) => {
                                    is_too_large(error, all, all - 1);
                                    refused.store(true, Ordering::SeqCst);
                                }
                            }
                        }
                    });
                }
            });
            assert!(refused.into_inner());
            let ept = open();
            lock(&ept.hierarchy).most = all;
            assert_eq!(ept.nodes(&sources, &everything).unwrap().len(), 10);

            // The root page itself is too large for the search.
            let policy = Policy {
                location: &location,
                missing,
            };
            let mut hierarchy = EptHierarchy::new(ept.info().cube());
            hierarchy.most = root - 1;
            let mut ledger = Ledger::default();
            let error = find_probe(&sources, &policy, &mut hierarchy, &mut ledger).unwrap_err();
            is_too_large(error, root, root - 1);
            assert!(ledger.skipped().is_empty());
        }
    }

    /// Pages that are still queued when one shows that the hierarchy is too
    /// large (D159) are not fetched (IO-11). Later queries are refused for the
    /// same reason, not as cancelled, and ask for nothing. At a limit of one
    /// request at a time; the last read would come after those pages.
    #[cfg(feature = "remote")]
    #[test]
    fn pages_queued_behind_a_refusal_are_not_fetched() {
        use crate::http::test_server::TestServer;
        use crate::{Environment, HttpSettings};

        let server = TestServer::start();
        server.serve_dir(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/synthetic/pdrf6/ept"
        ));
        let mut root = String::from("{\"0-0-0-0\": 31");
        for i in 0..8 {
            let key = format!("1-{}-{}-{}", i >> 2, (i >> 1) & 1, i & 1);
            root += &format!(", \"{key}\": -1");
            server.put(
                &format!("/ept-hierarchy/{key}.json"),
                format!("{{\"{key}\": 5}}"),
            );
        }
        server.put("/ept-hierarchy/0-0-0-0.json", root + "}");
        server.put("/next", "next");
        let mut settings = HttpSettings::default();
        settings.scheduler.initial_limit = 1;
        settings.scheduler.ceiling = 1;
        let sources = ByteSources::new(settings, Environment::default());
        let location = Location::parse(&server.url("/ept.json")).unwrap();
        let ept = EptDataset::open(&sources, &location, MissingUnits::Skip).unwrap();
        let opened = server.seen().len();
        lock(&ept.hierarchy).most = 9;
        server.limit_rate();
        let everything = EptQuery::default();
        let error = std::thread::scope(|scope| {
            let query = scope.spawn(|| ept.nodes(&sources, &everything).unwrap_err());
            // The body of one page alone.
            while server.waiting() == 0 && !query.is_finished() {
                std::thread::yield_now();
            }
            server.grant(1 << 20, None);
            query.join().unwrap()
        });
        assert!(matches!(error, Error::EptTooLarge { .. }), "{error}");
        let top = EptQuery {
            depth: Some(0),
            ..EptQuery::default()
        };
        for query in [&everything, &top] {
            let error = ept.nodes(&sources, query).unwrap_err();
            assert!(matches!(error, Error::EptTooLarge { .. }), "{error}");
        }
        assert!(ept.skipped().is_empty());
        std::thread::scope(|scope| {
            let next = Location::parse(&server.url("/next")).unwrap();
            let sources = &sources;
            let next = scope.spawn(move || {
                let next = sources.open(&next).unwrap();
                assert_eq!(next.read_all_metadata(10).unwrap(), b"next");
            });
            while !next.is_finished() {
                server.grant(1 << 20, None);
                std::thread::yield_now();
            }
        });
        // The page refused, and the one that took its place at most.
        let pages = server.seen().len() - opened - 1;
        assert!((1..=2).contains(&pages), "{pages}");
    }
}
