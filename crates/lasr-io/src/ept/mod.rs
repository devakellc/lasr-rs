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
//! warned of and listed, as [`MissingUnits`] says (IO-17).
//!
//! [`EptDataset::nodes`] and [`EptDataset::tiles`] wait for the network when
//! the dataset is remote: they are for a coordinator thread (EN-19). Opening
//! and reading a tile that was fetched computes only.
//!
//! What a dataset holds: the pages read, 32 bytes a node, and for a remote
//! dataset their text too, which the I/O scheduler keeps for the run (IO-11),
//! some 20 bytes a node; the bytes of the probe tile; the list of the units
//! left out. While the hierarchy is read and listed, up to four times that:
//! 122 MB at the peak for a local dataset of 1,049,089 nodes, of which 32 MB
//! stay. What a read holds is
//! said by [`EptTiles`] and [`EptTile`]. A file of a dataset longer than
//! [`MAX_INFO`], [`MAX_PAGE`] or, for a tile, the setting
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

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lasr_core::attribute::Scaling;
use lasr_core::cloud::Header;
use lasr_core::crs::Crs;
use lasr_core::schema::Schema;

pub use hierarchy::{EptHierarchy, EptKey, EptNode, EptQuery, EptWalk};
pub use info::{EptFault, EptInfo};
pub use ledger::{EptUnit, SkippedUnit};
pub use tile::{EptTile, EptTiles, FetchedTile};

use self::hierarchy::Step;
use self::ledger::Ledger;
use self::reads::Reads;
use crate::batch::ReadKind;
use crate::error::{Error, guarded};
use crate::las::LasFile;
use crate::location::Location;
use crate::memory::MemorySource;
use crate::source::ByteSources;
use crate::warning::{Warning, WarningKind};

/// The longest `ept.json` that is read, in bytes. Real ones hold a few
/// thousand; the schema and the WKT are what may be long.
pub const MAX_INFO: u64 = 16 << 20;

/// The longest hierarchy file that is read, in bytes: some 1.5 million nodes
/// (D109).
pub const MAX_PAGE: u64 = 32 << 20;

/// The most tiles that the search for the probe tile tries: when so many in a
/// row, in the order of their keys, do not serve, the dataset is not opened
/// (D108). Behind a signature that expired, every one of thousands would be
/// refused, one request after another.
pub const MAX_PROBES: u32 = 16;

/// What becomes of a run when a unit that a hierarchy lists cannot be read:
/// not fetched after the retries, not found, or not decoded (IO-17).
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
        let bytes = sources.open(location)?.read_all_metadata(MAX_INFO)?;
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
    /// a tile listed in two pages is one tile. A failure that may pass, such
    /// as a server that does not answer after the retries, is an error
    /// whatever `missing` says: which tile gives the schema and the scales
    /// must not depend on it.
    ///
    /// # Errors
    ///
    /// An `ept.json` that cannot be read or is refused ([`EptInfo::parse`]);
    /// a root page that cannot be read, whatever `missing` says (IO-17);
    /// another page that lies on the way to the probe tile, unless it may be
    /// missing; no tile with points that can be opened, or none among the
    /// first [`MAX_PROBES`].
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
    /// A page that cannot be read, unless it may be missing; a run that was
    /// cancelled; [`Error::EptPlaces`] when the query leaves out nodes by their
    /// cubes and a tile read before holds points outside its own (D132), which
    /// [`EptTile::read`] says too when the tile is read later. Of a remote dataset, a page that the query does not reach is
    /// not read, and what is wrong with it not known.
    pub fn nodes(&self, sources: &ByteSources, query: &EptQuery) -> Result<Vec<EptNode>, Error> {
        self.nodes_scaled(sources, query, self.schema().coordinates())
    }

    /// As [`nodes`](Self::nodes), for points that are read into the scales and
    /// offsets `coordinates` ([`EptTile::select_scaled`]), those of a chunk
    /// whose first source is another (DM-14).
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
        let mut hierarchy = lock(&self.hierarchy);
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
            let locations = wanted
                .iter()
                .map(|&key| policy.locate(EptUnit::Page, key))
                .collect::<Result<Vec<_>, _>>()?;
            for (index, read) in Reads::new(sources, locations, ReadKind::Metadata, MAX_PAGE)? {
                let Some(&key) = wanted.get(index) else {
                    continue;
                };
                let taken = read.and_then(|bytes| {
                    walk.page(key, &bytes)
                        .map_err(|reason| policy.invalid_page(key, reason))
                });
                if let Err(error) = taken {
                    let skipped = policy.skip(EptUnit::Page, key, None, error)?;
                    walk.leave_out(key);
                    lock(&self.ledger).skip(skipped);
                }
            }
        }
    }

    /// Fetches the tiles of nodes that [`nodes`](Self::nodes) gave, each
    /// whole and in one request (IO-40), but for the probe tile, which is in
    /// memory, and the tiles found missing before. The reads of a remote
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

    /// The units left out so far, every one, once, in the order of their keys
    /// (IO-17).
    pub fn skipped(&self) -> Vec<SkippedUnit> {
        lock(&self.ledger).skipped()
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

    fn invalid_page(&self, key: EptKey, reason: String) -> Error {
        Error::InvalidEpt {
            location: self
                .locate(EptUnit::Page, key)
                .unwrap_or_else(|_| self.location.clone())
                .to_string(),
            reason,
        }
    }

    /// The unit to list, when it may be left out; else its error again. The
    /// root page never may, nor may a unit whose error is not its own: the
    /// run was cancelled, or a coordinate does not fit the scale it is read
    /// into (DM-14).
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
        if self.missing == MissingUnits::Fail || root || !own {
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

/// Names the setting to raise in the error of a tile that is too long.
fn advise(error: Error) -> Error {
    error.advising("the setting max_tile_bytes allows longer tiles")
}

/// Whether a unit that failed so would fail again: it is not there, or its
/// bytes are not what they should be. Any other failure may pass.
fn is_lasting(error: &Error) -> bool {
    use std::io::ErrorKind;
    match error {
        Error::Request { failure, .. } => !failure.is_transient(),
        Error::File { error, .. } => matches!(
            error.kind(),
            ErrorKind::NotFound
                | ErrorKind::PermissionDenied
                | ErrorKind::IsADirectory
                | ErrorKind::FileTooLarge
        ),
        Error::InvalidLas { .. } | Error::UnsupportedLas { .. } | Error::InvalidEpt { .. } => true,
        _ => false,
    }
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
    while let Some(step) = search.step() {
        match step {
            Step::Page(key) => {
                let read = sources
                    .open(&policy.locate(EptUnit::Page, key)?)
                    .and_then(|source| source.read_all_metadata(MAX_PAGE))
                    .and_then(|bytes| {
                        search
                            .page(key, &bytes)
                            .map_err(|reason| policy.invalid_page(key, reason))
                    });
                if let Err(error) = read {
                    if !is_lasting(&error) {
                        return Err(error);
                    }
                    ledger.skip(policy.skip(EptUnit::Page, key, None, error)?);
                    search.leave_out(key);
                }
            }
            // Listed in two pages, and tried.
            Step::Node(node) if last == Some(node.key) => {}
            Step::Node(node) => {
                (tried, last) = (tried + 1, Some(node.key));
                let location = policy.locate(EptUnit::Tile, node.key)?;
                let opened = sources
                    .open(&location)
                    .and_then(|source| source.read_all(sources.settings().max_tile_bytes))
                    .map_err(advise)
                    .and_then(|bytes| {
                        let size = bytes.len() as u64;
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
    if tried == 0 && ledger.skipped().is_empty() {
        return Ok(None);
    }
    let gives = "gives the schema of its points";
    let mut reason = match tried {
        0 => "the pages of its hierarchy that were read list no tile with points".to_owned(),
        MAX_PROBES => format!(
            "none of the first {tried} tiles that its hierarchy lists with points, after which \
             the search ends, {gives}"
        ),
        _ => format!("none of the {tried} tiles that its hierarchy lists with points {gives}"),
    };
    if let Some(error) = first_failure {
        reason += &format!("; the first that could not be opened: {error}");
    }
    let skipped = ledger.skipped();
    if let Some(first) = skipped.first() {
        reason += &format!(
            "; pages of it that were left out: {}, the first because: {}",
            skipped.len(),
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

    /// The end of the run, by a cancel or by a panic of the scheduler, is no
    /// fault of a unit: it is not left out, nor passed over in the search for
    /// the probe tile.
    #[test]
    fn a_run_that_ended_leaves_no_unit_out() {
        let location = Location::Local("d/ept.json".into());
        let policy = Policy {
            location: &location,
            missing: MissingUnits::Skip,
        };
        let url = || Box::new(Url::parse("https://h.example/ept.json").unwrap());
        let key = EptKey::new(1, 0, 0, 0).unwrap();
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
            let refused = Error::Request {
                url: url(),
                range: None,
                failure: Failure::Final,
                cause: "refused".to_owned(),
            };
            assert!(is_lasting(&refused));
            assert_eq!(policy.skip(unit, key, None, refused).unwrap().key, key);
        }
    }
}
