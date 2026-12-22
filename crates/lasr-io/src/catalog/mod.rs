//! The catalog of the sources of a run (5.8, IO-43 to IO-47, DM-39): what is
//! known of each source before a point is read.
//!
//! [`Catalog::build`] takes the inputs of a run, which are files and
//! directories, or one `.vpc` file. The headers of files are read when the
//! catalog is built; the files of a `.vpc` file are not opened, unless the
//! VPC does not say where they are or how many points they hold, without
//! which there is no catalog (lasR opens a file without `proj:bbox` too).
//! What else a VPC leaves out is filled when a source is first opened
//! ([`CatalogSource::fill`]), or for all of them when a stage needs it before
//! ([`Catalog::fill_all`]).
//!
//! The library prints nothing: what was tolerated is in
//! [`Catalog::warnings`].
//!
//! This is the first half of work package P1-9: sources of the local file
//! system. An input that is remote, or an `ept.json`, is told apart and
//! refused in one place, `Input::of` and `Catalog::build`, where the second
//! half adds them.
//!
//! What lasR does is read in `FileCollection`
//! (`src/LASRcore/FileCollection.cpp` at `c16f7aa9`).

mod header;
mod json;
pub mod vpc;

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use lasr_core::attribute::Scaling;
use lasr_core::crs::{Crs, CrsSource};
use lasr_core::grid::BoundingBox;
use lasr_core::schema::Schema;

pub use header::{SourceHeader, SourceKind, SpatialIndex};

use crate::error::Error;
use crate::las::LasFile;
use crate::location::Location;
use crate::source::{ByteSource, ByteSources, LocalFile};
use crate::warning::{Warning, WarningKind};

/// The sources of a run, in catalog order (IO-43).
#[derive(Debug)]
pub struct Catalog {
    sources: Vec<CatalogSource>,
    bounds: BoundingBox,
    point_count: u64,
    /// Those of building the catalog, but for those of the headers kept.
    warnings: Vec<Warning>,
}

/// One source of a catalog (IO-47). Its location, its horizontal bounds and
/// its point count are always known. The rest is what the header of the file
/// says, known once the file was opened: at once for a source given as a
/// file, later for one listed by a VPC. What the VPC declares stands, also
/// once the file was opened (DM-35).
#[derive(Debug)]
pub struct CatalogSource {
    location: Location,
    bounds: BoundingBox,
    point_count: u64,
    /// What a VPC declares beyond these.
    declared_z: Option<[f64; 2]>,
    declared_crs: Option<Arc<Crs>>,
    declared_index: Option<bool>,
    header: OnceLock<SourceHeader>,
}

/// What an input is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Input {
    /// A LAS or LAZ file, COPC included.
    File,
    Directory,
    Vpc,
    Ept,
    /// A LAX file, passed over as lasR passes over it: a list of the files
    /// of a directory holds those of its tiles.
    Lax,
}

impl Input {
    /// What the input at a location is, by the extension of its name, in any
    /// case, and for a local path by what the file system says.
    fn of(location: &Location) -> Result<Self, Error> {
        if let Location::Local(path) = location {
            let metadata = std::fs::metadata(path).map_err(|error| file_error(path, error))?;
            if metadata.is_dir() {
                return Ok(Self::Directory);
            }
            if !metadata.is_file() {
                return Err(unknown(location));
            }
        }
        // A URL is printed without its query string.
        let name = match location {
            Location::Local(path) => path.file_name().unwrap_or_default().to_string_lossy(),
            _ => location.to_string().into(),
        };
        let name = name.rsplit('/').next().unwrap_or_default();
        if name == "ept.json" {
            return Ok(Self::Ept);
        }
        let extension = name.rsplit_once('.').map_or("", |(_, e)| e);
        match extension.to_ascii_lowercase().as_str() {
            "las" | "laz" => Ok(Self::File),
            "vpc" => Ok(Self::Vpc),
            "lax" => Ok(Self::Lax),
            _ => Err(unknown(location)),
        }
    }
}

fn unknown(location: &Location) -> Error {
    Error::UnknownInput {
        location: location.to_string(),
    }
}

fn file_error(path: &Path, error: io::Error) -> Error {
    Error::File {
        path: path.to_path_buf(),
        range: None,
        error,
    }
}

impl Catalog {
    /// The catalog of the inputs of a run (IO-43): files and directories, or
    /// one `.vpc` file. The headers of files are read; no point is.
    ///
    /// The order is that of the inputs; the `.las` and `.laz` files of a
    /// directory, not those of its own directories, come in the byte order of
    /// their names (V19), and those of a VPC in the order of its features. A
    /// source of zero points is left out, with a warning (IO-44).
    ///
    /// # Errors
    ///
    /// An input that does not exist or is of no known type; a `.vpc` file or
    /// an `ept.json` with any other input; a source that cannot be read, whose
    /// error names it, or whose header declares bounds that are none; a
    /// `.vpc` file that is malformed; no source at all, or none with points.
    /// Until the second half of P1-9, a remote input and an `ept.json`.
    pub fn build(inputs: &[Location], sources: &ByteSources) -> Result<Self, Error> {
        let kinds = inputs
            .iter()
            .map(Input::of)
            .collect::<Result<Vec<_>, _>>()?;
        let alone = |kind| kinds.contains(&kind) && inputs.len() > 1;
        if alone(Input::Vpc) || alone(Input::Ept) {
            return Err(Error::Catalog {
                reason: "a .vpc file or an ept.json is the only input of a run: it cannot be \
                         mixed with files, directories or another one"
                    .into(),
            });
        }
        // The second half of P1-9 puts remote inputs and EPT sources here.
        for (location, kind) in inputs.iter().zip(&kinds) {
            if location.is_remote() || *kind == Input::Ept {
                return Err(Error::InputNotBuilt {
                    location: location.to_string(),
                });
            }
        }
        if let ([Location::Local(path)], [Input::Vpc]) = (inputs, &kinds[..]) {
            return Self::from_vpc(path, sources);
        }
        let mut files = Vec::new();
        for (location, kind) in inputs.iter().zip(&kinds) {
            match (kind, location) {
                (Input::Directory, Location::Local(path)) => {
                    files.extend(list(path)?.into_iter().map(Location::Local));
                }
                (Input::File, _) => files.push(location.clone()),
                _ => {}
            }
        }
        let headers = header::read_all(sources, &files.iter().collect::<Vec<_>>())?;
        let mut builder = Builder::default();
        for (location, header) in files.into_iter().zip(headers) {
            builder.push(location, header.point_count, |location| {
                Ok(CatalogSource {
                    bounds: header.horizontal(&location)?,
                    location,
                    point_count: header.point_count,
                    declared_z: None,
                    declared_crs: None,
                    declared_index: None,
                    header: OnceLock::from(header),
                })
            })?;
        }
        builder.finish()
    }

    /// The catalog of a `.vpc` file (IO-46).
    fn from_vpc(path: &Path, sources: &ByteSources) -> Result<Self, Error> {
        let bytes = LocalFile::open(path)?.read_all()?;
        let base = Location::Local(path.to_path_buf());
        let invalid = |fault: vpc::VpcFault| Error::InvalidVpc {
            location: base.to_string(),
            feature: fault.feature,
            reason: fault.reason,
        };
        let vpc = vpc::parse(&bytes).map_err(invalid)?;
        drop(bytes);
        let mut items = Vec::with_capacity(vpc.items.len());
        for (number, item) in (1u64..).zip(vpc.items) {
            let fault = |reason| {
                invalid(vpc::VpcFault {
                    feature: Some(number),
                    reason,
                })
            };
            let location = base
                .resolve(&item.href)
                .map_err(|e| fault(format!("its href cannot be used: {e}")))?;
            let is_ept = match &location {
                Location::Local(path) => path.ends_with("ept.json"),
                remote => remote.to_string().ends_with("/ept.json"),
            };
            if is_ept {
                return Err(fault(
                    "its file is an ept.json; a virtual point cloud lists LAS and LAZ files".into(),
                ));
            }
            items.push((location, item));
        }
        // Without its bounds or its count a source cannot be planned: its
        // file is opened now, unless it is left out in any case.
        let incomplete = |item: &vpc::VpcItem| {
            item.point_count != Some(0) && (item.bounds.is_none() || item.point_count.is_none())
        };
        let missing: Vec<&Location> = items
            .iter()
            .filter(|(_, item)| incomplete(item))
            .map(|(location, _)| location)
            .collect();
        let mut headers = header::read_all(sources, &missing)?.into_iter();
        let mut builder = Builder {
            warnings: vpc.warnings.finish(&base),
            ..Builder::default()
        };
        for (location, item) in items {
            let header = incomplete(&item).then(|| headers.next()).flatten();
            let count = item
                .point_count
                .or(header.as_ref().map(|h| h.point_count))
                .unwrap_or_default();
            builder.push(location, count, |location| {
                let bounds = match (item.bounds, &header) {
                    (Some(bounds), _) => bounds,
                    (None, Some(header)) => header.horizontal(&location)?,
                    // Not reached: the file was opened for its bounds.
                    (None, None) => return Err(unknown(&location)),
                };
                Ok(CatalogSource {
                    location,
                    bounds,
                    point_count: count,
                    declared_z: item.z,
                    declared_crs: item.crs,
                    declared_index: item.indexed,
                    header: header.map(OnceLock::from).unwrap_or_default(),
                })
            })?;
        }
        builder.finish()
    }

    /// The sources, in catalog order. There is at least one.
    pub fn sources(&self) -> &[CatalogSource] {
        &self.sources
    }

    /// The union of the horizontal bounds of the sources.
    pub fn bounds(&self) -> BoundingBox {
        self.bounds
    }

    /// The sum of the point counts of the sources.
    pub fn point_count(&self) -> u64 {
        self.point_count
    }

    /// The CRS of the catalog: that of its first source (DM-39). `None` when
    /// that source has none, or when it is not known yet
    /// ([`CatalogSource::is_crs_known`]).
    pub fn crs(&self) -> Option<&Crs> {
        self.sources.first().and_then(CatalogSource::crs)
    }

    /// Opens every source not opened yet, and fills what it did not say
    /// (IO-47): a stage that needs it at plan time has the planner do this
    /// first.
    ///
    /// # Errors
    ///
    /// That of the first source, in catalog order, that cannot be read.
    pub fn fill_all(&self, sources: &ByteSources) -> Result<(), Error> {
        let closed: Vec<&CatalogSource> = self
            .sources
            .iter()
            .filter(|s| s.header().is_none())
            .collect();
        let locations: Vec<&Location> = closed.iter().map(|s| &s.location).collect();
        for (source, header) in closed.iter().zip(header::read_all(sources, &locations)?) {
            source.header.get_or_init(|| header);
        }
        Ok(())
    }

    /// What was tolerated so far: when the catalog was built, in the sources
    /// opened so far, in catalog order, and last, when the CRS known so far
    /// differ, the warning of DM-39. A caller that fills sources asks again,
    /// and reports each warning once.
    pub fn warnings(&self) -> Vec<Warning> {
        let mut warnings = self.warnings.clone();
        for source in &self.sources {
            source.push_warnings(&mut warnings);
        }
        warnings.extend(self.mixed_crs());
        warnings
    }

    /// The warning of DM-39: how many of the sources whose CRS is known have
    /// another than the first source, none being another than any, as in
    /// lasR. Nothing is said while that of the first is not known.
    fn mixed_crs(&self) -> Option<Warning> {
        let first = self.sources.first().filter(|s| s.is_crs_known())?;
        let mut others = self
            .sources
            .iter()
            .filter(|s| s.is_crs_known() && !same_crs(first.crs(), s.crs()));
        let other = others.next()?;
        Some(Warning {
            location: other.location.clone(),
            kind: WarningKind::MixedCrs {
                first: first.location.clone(),
                count: 1 + others.count() as u64,
            },
        })
    }
}

impl CatalogSource {
    /// Where the source is.
    pub fn location(&self) -> &Location {
        &self.location
    }

    /// The horizontal bounds declared: by the VPC, else by the header of the
    /// file. Points may lie outside (V28).
    pub fn bounds(&self) -> BoundingBox {
        self.bounds
    }

    /// The lowest and highest Z declared, unchecked; `None` until the file is
    /// opened when a VPC does not say.
    pub fn z(&self) -> Option<[f64; 2]> {
        self.declared_z
            .or_else(|| self.header().map(|h| [h.bounds[2], h.bounds[5]]))
    }

    /// The number of points: from the VPC, else from the header.
    pub fn point_count(&self) -> u64 {
        self.point_count
    }

    /// The CRS: the one the VPC declares, else the file's (DM-35). `None`
    /// when the file has none, or when it is not known yet
    /// ([`is_crs_known`](Self::is_crs_known)).
    pub fn crs(&self) -> Option<&Crs> {
        self.declared_crs
            .as_deref()
            .or_else(|| self.header()?.crs.as_deref())
    }

    /// Whether [`crs`](Self::crs) is final: a VPC declares it, or the file
    /// was opened.
    pub fn is_crs_known(&self) -> bool {
        self.declared_crs.is_some() || self.header().is_some()
    }

    /// Whether the source has a spatial index: what was found once the file
    /// was opened, before that what the VPC says; `None` when it does not.
    pub fn is_indexed(&self) -> Option<bool> {
        match self.index() {
            Some(index) => Some(index != SpatialIndex::None),
            None => self.declared_index,
        }
    }

    /// What the file is; `None` until it is opened.
    pub fn kind(&self) -> Option<SourceKind> {
        self.header().map(|h| h.kind)
    }

    /// The spatial index found; `None` until the file is opened.
    pub fn index(&self) -> Option<SpatialIndex> {
        self.header().map(|h| h.index)
    }

    /// The schema of the points; `None` until the file is opened.
    pub fn schema(&self) -> Option<&Arc<Schema>> {
        self.header().map(|h| &h.schema)
    }

    /// The scales and offsets of X, Y and Z; `None` until the file is opened.
    pub fn scaling(&self) -> Option<[Scaling; 3]> {
        self.schema().map(|s| s.coordinates())
    }

    /// Whether the header of the file was read, so that everything is known.
    pub fn is_filled(&self) -> bool {
        self.header().is_some()
    }

    /// Fills what is not known yet from the file, opened by a caller that is
    /// about to read its points (IO-47). Does nothing when it is all known.
    ///
    /// # Errors
    ///
    /// Those of [`LasFile::crs`]; a file that is not this source.
    pub fn fill(&self, file: &LasFile) -> Result<(), Error> {
        if *file.location() != self.location {
            return Err(Error::Catalog {
                reason: format!("{} is not {}", file.location(), self.location),
            });
        }
        if !self.is_filled() {
            let header = SourceHeader::of(file)?;
            self.header.get_or_init(|| header);
        }
        Ok(())
    }

    fn header(&self) -> Option<&SourceHeader> {
        self.header.get()
    }

    /// The warnings of the header, and where it contradicts the VPC: a stale
    /// VPC, whose values stand.
    fn push_warnings(&self, warnings: &mut Vec<Warning>) {
        let Some(header) = self.header() else { return };
        warnings.extend(header.warnings.iter().cloned());
        let mut push = |kind| {
            warnings.push(Warning {
                location: self.location.clone(),
                kind,
            });
        };
        if header.point_count != self.point_count {
            push(WarningKind::VpcCountDiffers {
                declared: self.point_count,
                held: header.point_count,
            });
        }
        let code = |crs: &Option<Arc<Crs>>| crs.as_ref().and_then(|c| c.info().horizontal);
        if let (Some(declared), Some(held)) = (code(&self.declared_crs), code(&header.crs))
            && declared != held
        {
            push(WarningKind::VpcCrsDiffers { declared, held });
        }
    }
}

/// Whether two sources have the same CRS (DM-39). lasR compares the code and
/// the text of the WKT, which GDAL makes for a CRS of GeoTIFF keys. Here two
/// WKT are the same when their texts are; two CRS of keys or codes when the
/// codes, the kind and the unit are, or else, for user-defined keys, when the
/// contents of the key records are; and a WKT and keys are never the same.
fn same_crs(a: Option<&Crs>, b: Option<&Crs>) -> bool {
    let (a, b) = match (a, b) {
        (None, None) => return true,
        (Some(a), Some(b)) => (a, b),
        _ => return false,
    };
    if std::ptr::eq(a, b) || a == b {
        return true;
    }
    match (a.source(), b.source()) {
        (CrsSource::Wkt(_), _) | (_, CrsSource::Wkt(_)) => false,
        _ if a.info().code.is_some() => a.info() == b.info(),
        (CrsSource::GeoKeys(a), CrsSource::GeoKeys(b)) => a
            .iter()
            .map(|r| (r.record_id, &r.payload))
            .eq(b.iter().map(|r| (r.record_id, &r.payload))),
        _ => false,
    }
}

/// The `.las` and `.laz` files of a directory, in any case of the extension,
/// in the byte order of their names. A directory of such a name is passed
/// over; a link to nothing is not, and fails when it is opened.
fn list(directory: &Path) -> Result<Vec<PathBuf>, Error> {
    let error = |error| file_error(directory, error);
    let mut names = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(error)? {
        let name = entry.map_err(error)?.file_name();
        let is_las = Path::new(&name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("las") || e.eq_ignore_ascii_case("laz"));
        if is_las && !directory.join(&name).is_dir() {
            names.push(name);
        }
    }
    names.sort_unstable_by(|a, b| a.as_encoded_bytes().cmp(b.as_encoded_bytes()));
    Ok(names.into_iter().map(|n| directory.join(n)).collect())
}

/// Gathers the sources of a catalog in their order.
#[derive(Default)]
struct Builder {
    sources: Vec<CatalogSource>,
    warnings: Vec<Warning>,
}

impl Builder {
    /// Adds the source that `make` gives, or leaves it out with a warning
    /// when it holds no point: its bounds are then not looked at, since those
    /// of an empty file mean nothing.
    fn push(
        &mut self,
        location: Location,
        point_count: u64,
        make: impl FnOnce(Location) -> Result<CatalogSource, Error>,
    ) -> Result<(), Error> {
        if point_count == 0 {
            self.warnings.push(Warning {
                location,
                kind: WarningKind::NoPoints,
            });
        } else {
            self.sources.push(make(location)?);
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Catalog, Error> {
        let mut seen = HashSet::new();
        for source in &self.sources {
            if !seen.insert(&source.location) {
                self.warnings.push(Warning {
                    location: source.location.clone(),
                    kind: WarningKind::RepeatedSource,
                });
            }
        }
        let error = |reason: &str| Error::Catalog {
            reason: reason.into(),
        };
        let mut bounds: Option<BoundingBox> = None;
        let mut point_count = 0u64;
        for source in &self.sources {
            let b = source.bounds;
            bounds = Some(match bounds {
                None => b,
                Some(a) => BoundingBox::new(
                    a.xmin().min(b.xmin()),
                    a.ymin().min(b.ymin()),
                    a.xmax().max(b.xmax()),
                    a.ymax().max(b.ymax()),
                )
                .map_err(|e| error(&e.to_string()))?,
            });
            point_count = point_count
                .checked_add(source.point_count)
                .ok_or_else(|| error("the point counts of the sources add up to 2^64 or more"))?;
        }
        let bounds = bounds.ok_or_else(|| {
            error(
                if self
                    .warnings
                    .iter()
                    .any(|w| w.kind == WarningKind::NoPoints)
                {
                    "there is nothing to read: every source holds zero points"
                } else {
                    "there is nothing to read: the inputs hold no LAS or LAZ file"
                },
            )
        })?;
        Ok(Catalog {
            sources: self.sources,
            bounds,
            point_count,
            warnings: self.warnings,
        })
    }
}
