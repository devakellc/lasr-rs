//! The catalog of the sources of a run (5.8, IO-43 to IO-47, DM-39): what is
//! known of each source before a point is read.
//!
//! [`Catalog::build`] takes the inputs of a run, which are files, directories
//! and the `ept.json` of EPT datasets, or one `.vpc` file. The
//! headers of files are read when the catalog is built; the files of a `.vpc`
//! file are not opened, unless the VPC does not say where they are or how many
//! points they hold, without which there is no catalog (lasR opens a file
//! without `proj:bbox` too); the file system is asked whether the local ones
//! are there. What else a VPC leaves out is filled when a source is first
//! opened ([`Catalog::fill`]), or for all of them when a stage needs it before
//! ([`Catalog::fill_all`]). A run ends with the first source that cannot be
//! read; [`Catalog::build_readable`] goes on past it, for `lasrust info`.
//!
//! The library prints nothing: what was tolerated is in
//! [`Catalog::warnings`] and [`Catalog::totals`].
//!
//! Files may be local or remote, and so may a `.vpc` file and those it lists:
//! every location is opened by [`ByteSources`], which says what it cannot
//! open. A remote directory cannot be listed and is refused, by `Input::of`.
//!
//! An EPT dataset is one source, opened when the catalog is built and kept
//! open ([`CatalogSource::ept`]): what a run then reads of it, it reads from
//! there, and asks for nothing twice.
//!
//! What lasR does is read in `FileCollection`
//! (`src/LASRcore/FileCollection.cpp` at `c16f7aa9`).

mod header;
mod turns;
pub mod vpc;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use lasrust_core::attribute::Scaling;
use lasrust_core::cloud::GpsTimeType;
use lasrust_core::crs::{Crs, CrsInfo, CrsKind, CrsSource};
use lasrust_core::grid::BoundingBox;
use lasrust_core::schema::Schema;

use header::{Read, Reading};
pub use header::{RecordHeader, SourceHeader, SourceKind, SpatialIndex};

use crate::ept::{EptDataset, MissingUnits};
use crate::error::{Error, guarded, shown_path};
use crate::las::{LasFile, PointFormat};
use crate::location::{LocalPath, Location, holds_scheme};
use crate::source::{ByteSources, was_redirected};
use crate::warning::{Gathered, Warning, WarningKind, describe};

/// The longest local `.vpc` file that is read, in bytes (D109): 750,000
/// features like those of lasR's `bcts.vpc`, 2.8 KB each. That of a remote one
/// is a setting, `HttpSettings::max_vpc_bytes`.
const MAX_VPC: u64 = 2 << 30;

/// The sources of a run, in catalog order (IO-43).
#[derive(Debug)]
pub struct Catalog {
    sources: Vec<CatalogSource>,
    bounds: BoundingBox,
    point_count: Option<u64>,
    warnings: Mutex<Gathered>,
    told: Mutex<Told>,
    /// The VPC the catalog was read from, when a redirect answered it.
    redirected: Option<String>,
    /// Whether the headers of the records of each file are kept.
    records: bool,
}

/// The warnings that [`Catalog::warnings`] gave, whose places stay: the datasets go on
/// giving some while they are read.
#[derive(Debug, Default)]
struct Told {
    all: Vec<Warning>,
    /// How many of them are the catalog's own,
    own: usize,
    /// and how many of each dataset.
    of_datasets: Vec<usize>,
}

/// What [`Catalog::build_with`] is told beside the inputs.
#[derive(Clone, Copy, Debug, Default)]
pub struct CatalogOptions {
    /// Keep the headers of the records of each file
    /// ([`CatalogSource::records`]).
    pub records: bool,
    /// What becomes of the run when a unit of an EPT dataset cannot be read
    /// (IO-17), in the search for its probe tile and, since the catalog keeps
    /// the dataset, in all that is read of it.
    pub missing: MissingUnits,
}

/// One source of a catalog (IO-47). Its location, its horizontal bounds and,
/// but for an EPT dataset that does not count its points, its point count are
/// always known. The rest is what the header of the file
/// says, known once the file was opened: at once for a source given as a
/// file, later for one listed by a VPC. What the VPC declares stands, also
/// once the file was opened (DM-35).
#[derive(Debug)]
pub struct CatalogSource {
    location: Location,
    bounds: BoundingBox,
    point_count: Option<u64>,
    /// Whether the header of a file gave the count.
    is_counted: bool,
    /// What a VPC declares beyond these.
    declared_z: Option<[f64; 2]>,
    declared_crs: Option<Arc<Crs>>,
    declared_index: Option<bool>,
    header: OnceLock<SourceHeader>,
    /// The dataset, when the source is one.
    ept: Option<Box<EptDataset>>,
}

/// A catalog that was built past the sources that cannot be read
/// ([`Catalog::build_readable`]).
#[derive(Debug)]
pub struct Readable {
    /// The catalog of the sources that were read; `None` when none is left,
    /// each being unreadable or, beside an unreadable one, without points.
    pub catalog: Option<Catalog>,
    /// The sources that could not be read, in catalog order.
    pub unreadable: Vec<Unreadable>,
    /// What was tolerated when there is no catalog to say it.
    gathered: Gathered,
}

impl Readable {
    /// What was tolerated: [`Catalog::warnings`], then [`Catalog::totals`].
    pub fn warnings(&self) -> Vec<Warning> {
        let Some(catalog) = &self.catalog else {
            let kept = self.gathered.kept().iter().cloned();
            return kept.chain(self.gathered.omitted()).collect();
        };
        let mut warnings = catalog.warnings();
        warnings.extend(catalog.totals());
        warnings
    }
}

/// A source that could not be read (D104).
#[derive(Debug)]
pub struct Unreadable {
    /// Where it is, or should be.
    pub location: Location,
    /// Why it could not be read. The message may name another file, a tile of
    /// a dataset, or none, when S3 access could not be set up.
    pub error: Error,
}

impl Unreadable {
    /// The location as the message shows it (IO-4): that of a local file that
    /// is not there may be a URL that lost its scheme, and is given without
    /// what could be a signature or a password.
    pub fn name(&self) -> String {
        match (&self.location, &self.error) {
            (
                Location::Local(location),
                Error::File {
                    path,
                    range: None,
                    error,
                },
            ) if path == location.given() => shown_path(path, error),
            (location, _) => location.to_string(),
        }
    }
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
            let metadata = std::fs::metadata(path.on_disk())
                .map_err(|error| file_error(path.given(), error))?;
            if metadata.is_dir() {
                return Ok(Self::Directory);
            }
            if !metadata.is_file() {
                return Err(unknown(location));
            }
        }
        Self::named(location)
    }

    /// As [`of`](Self::of), with the error of an input that is left out for
    /// it. When this `goes_on`, a local input that is not there, that cannot be
    /// looked at or that is no regular file is what its name says that it was
    /// meant to be: a file, for which a `.lax` counts here, or a dataset
    /// (D164). One that is not there or cannot be looked at, whose name does
    /// not say what it is, is taken for a directory, and is left out (D167). A
    /// VPC says what the catalog is, and ends it.
    fn of_given(location: &Location, goes_on: bool) -> Result<(Self, Option<Error>), Error> {
        let error = match Self::of(location) {
            Err(error) if goes_on => error,
            kind => return Ok((kind?, None)),
        };
        match (Self::named(location), error) {
            (Ok(Self::File | Self::Lax), _) => Ok((Self::File, None)),
            (Ok(Self::Ept), _) => Ok((Self::Ept, None)),
            (Err(_), error @ Error::File { .. }) => Ok((Self::Directory, Some(error))),
            (_, error) => Err(error),
        }
    }

    /// What an input that is no directory is, by its name.
    fn named(location: &Location) -> Result<Self, Error> {
        let name = match location {
            Location::Local(path) => path
                .given()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            // A URL is printed without its query string: what follows its
            // host, or an S3 location's bucket.
            _ => location
                .to_string()
                .splitn(4, '/')
                .nth(3)
                .unwrap_or_default()
                .to_owned()
                .into(),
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
    let remote = location.is_remote();
    let location = location.to_string();
    if remote {
        Error::UnknownRemoteInput { location }
    } else {
        Error::UnknownInput { location }
    }
}

/// The error of a file that is not there, saying so when the VPC that lists
/// it was redirected.
fn beside(redirected: Option<&str>, error: Error) -> Error {
    match redirected {
        Some(vpc) if error.is_not_found() => Error::RedirectedVpc {
            vpc: vpc.to_owned(),
            error: Box::new(error),
        },
        _ => error,
    }
}

/// An href as a reference to resolve against `base` (IO-41). Writers of VPC
/// files put names into hrefs as they are, and those of remote files are then
/// no URL: what a URL cannot hold in a name is percent-encoded, spaces and
/// other characters than those of ASCII, a `%` that starts no code, and `#`,
/// which would cut the name and ask for another file; in a name without
/// scheme or host, `@` too, which a location given refuses (IO-2). A `%20`
/// stays what it is in a URL, and `?` starts a query string (D107). What
/// stands before the path of a full URL is no name and is left as written. An
/// href beside a local VPC or one on S3 is a name, and is not changed, nor is
/// an S3 location or another that holds a `://`, all of them refused beside a
/// remote VPC: a message must find the `@` of a password in it (IO-4). Spaces
/// around an href, which are no part of a name, are gone when a VPC is parsed.
fn as_reference<'a>(base: &Location, href: &'a str) -> Cow<'a, str> {
    let starts = |start: &str| {
        href.get(..start.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(start))
    };
    let url = ["http://", "https://", "/vsicurl/"].into_iter().any(starts);
    let location = url || holds_scheme(href) || href.starts_with("/vsis3/");
    if !url && (location || !matches!(base, Location::Http(_))) {
        return Cow::Borrowed(href);
    }
    // The host, and the user information before it, are what they are: what
    // follows them is a name. Without a path after the host there is none.
    let host = match href.find("//") {
        Some(at) if url || at == 0 => at + 2,
        _ if url => return Cow::Borrowed(href),
        _ => 0,
    };
    let path = match href[host..].find(['/', '?', '#']) {
        _ if host == 0 => 0,
        Some(at) if href[host + at..].starts_with('/') => host + at,
        _ => return Cow::Borrowed(href),
    };
    let relative = host == 0;
    let bytes = &href.as_bytes()[path..];
    let is_code = |at: usize| {
        let digits = bytes.get(at + 1..at + 3);
        digits.is_some_and(|d| d.iter().all(u8::is_ascii_hexdigit))
    };
    let mut text = String::with_capacity(href.len());
    text.push_str(&href[..path]);
    for (at, &byte) in bytes.iter().enumerate() {
        let encode = match byte {
            b'%' => !is_code(at),
            b'#' | b' ' | b'"' | b'<' | b'>' | b'[' | b'\\' | b']' | b'^' | b'`' | b'{' | b'|'
            | b'}' => true,
            b'@' => relative,
            _ => !byte.is_ascii(),
        };
        if encode {
            // Writing to a string never fails.
            let _ = write!(text, "%{byte:02X}");
        } else {
            text.push(char::from(byte));
        }
    }
    Cow::Owned(text)
}

fn file_error(path: &Path, error: io::Error) -> Error {
    Error::File {
        path: path.to_path_buf(),
        range: None,
        error,
    }
}

impl Catalog {
    /// The catalog of the inputs of a run (IO-43): files, directories and
    /// `ept.json`, or one `.vpc` file. The headers of files are read; no
    /// point is.
    ///
    /// The order is that of the inputs; the `.las` and `.laz` files of a
    /// directory, not those of its own directories, come in the byte order of
    /// their names (V19), and those of a VPC in the order of its features. A
    /// source of zero points is left out, with a warning (IO-44). One file
    /// reached twice, whatever its names, is refused (D73).
    ///
    /// An EPT dataset is opened for it ([`EptDataset::open`]): that takes the
    /// `ept.json`, the pages of the hierarchy as far as the first tile that
    /// can be opened, and that tile, three requests as a rule. An `ept.json`
    /// in a directory is passed over, as a `.vpc` is.
    ///
    /// # Errors
    ///
    /// An input that does not exist or is of no known type; a `.vpc` file
    /// with any other input; a source that cannot be read, whose
    /// error names it, or whose header declares bounds that are none; a
    /// `.vpc` file that is malformed; no source at all, or none with points.
    /// A remote directory. Those of [`EptDataset::open`]. Of
    /// several files at fault, the first in catalog order, whatever the order
    /// in which remote ones answer, and only then of several datasets;
    /// [`Error::Cancelled`] when the run is
    /// cancelled ([`ByteSources::cancel`]).
    ///
    /// Remote headers are waited for: a thread of the computation pool never
    /// builds a catalog (EN-19).
    pub fn build(inputs: &[Location], sources: &ByteSources) -> Result<Self, Error> {
        Self::build_with(inputs, sources, CatalogOptions::default())
    }

    /// As [`build`](Self::build), keeping the headers of the records of each
    /// file as well ([`CatalogSource::records`]), as `lasrust info` does (CL-4): a
    /// file is opened once for everything that is told of it. The extended
    /// records are then always listed, which can cost a request more than a
    /// run makes (IO-33).
    ///
    /// # Errors
    ///
    /// Those of [`build`](Self::build), and extended records that cannot be
    /// listed.
    pub fn build_with_records(inputs: &[Location], sources: &ByteSources) -> Result<Self, Error> {
        let options = CatalogOptions {
            records: true,
            ..CatalogOptions::default()
        };
        Self::build_with(inputs, sources, options)
    }

    /// As [`build`](Self::build), with options.
    ///
    /// # Errors
    ///
    /// Those of [`build`](Self::build), and of
    /// [`build_with_records`](Self::build_with_records) when they are asked
    /// for.
    pub fn build_with(
        inputs: &[Location],
        sources: &ByteSources,
        options: CatalogOptions,
    ) -> Result<Self, Error> {
        Builder::of(inputs, sources, options, false)?.finish(options.records, false)
    }

    /// As [`build_with`](Self::build_with), going on past each source that
    /// cannot be read, for `lasrust info` (D104, D164): a file of a directory or
    /// of a VPC, a file or an `ept.json` that is itself an input, whether it
    /// is not there, is no regular file, cannot be fetched or cannot be
    /// decoded; and a directory that is not there or cannot be listed to its
    /// end, for which an input that is not there is taken when its name does
    /// not say what it is (D167). The catalog holds the others.
    ///
    /// A server that fails for three remote files in a row, by no answer, one
    /// that it does not finish, or one that says that it is overloaded or
    /// failing (D186, D187), each after the retries, and gave none before, is
    /// given up: its other files are not asked for, and have
    /// [`Error::ServerGivenUp`] (D168). So is one that redirects them to servers
    /// that fail so (D170). Point counts that add up to 2^64 or more are a
    /// warning ([`WarningKind::PointCountsTooLarge`]).
    ///
    /// The files of a VPC are all opened, as [`fill_all`](Self::fill_all)
    /// does, so that every source of the catalog is filled and one that
    /// cannot be opened is in neither its bounds nor its count.
    ///
    /// # Errors
    ///
    /// What concerns no single source: those of [`build`](Self::build) for the
    /// inputs, among them one that is there and of no known type, a remote
    /// directory and a VPC that cannot be read; and a run that has ended
    /// ([`Error::ended_run`]), with which every file not read yet would else be
    /// named (D130). No other error is one, though a run may end with it
    /// ([`Error::concerns_run`]): S3 access that is refused or not set up, a
    /// network that does not work, no file descriptor left, a dataset that is
    /// too large, an answer that is no LAS file at all (D172), a reader that
    /// panicked (D173). Another source may be read all the same (D150, CL-4).
    pub fn build_readable(
        inputs: &[Location],
        sources: &ByteSources,
        options: CatalogOptions,
    ) -> Result<Readable, Error> {
        Builder::of(inputs, sources, options, true)?.finish_readable(options.records)
    }

    /// The sources, in catalog order. There is at least one.
    pub fn sources(&self) -> &[CatalogSource] {
        &self.sources
    }

    /// The union of the horizontal bounds of the sources.
    pub fn bounds(&self) -> BoundingBox {
        self.bounds
    }

    /// The sum of the point counts of the sources; `None` when that of one is
    /// not known ([`CatalogSource::point_count`]), or, in a catalog that
    /// [went on](Self::build_readable), when it is 2^64 or more.
    pub fn point_count(&self) -> Option<u64> {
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
    /// That of the first source, in catalog order, that cannot be read; then
    /// none is filled.
    pub fn fill_all(&self, sources: &ByteSources) -> Result<(), Error> {
        self.fill_those(sources, |_| true)
    }

    /// As [`fill_all`](Self::fill_all), for the sources that `wanted` holds for,
    /// by their index: a run over a few queries reads the headers of the files
    /// that they meet, and not of every file that a VPC lists.
    ///
    /// # Errors
    ///
    /// Those of [`fill_all`](Self::fill_all), of these sources.
    pub fn fill_those(
        &self,
        sources: &ByteSources,
        mut wanted: impl FnMut(usize) -> bool,
    ) -> Result<(), Error> {
        let closed: Vec<&CatalogSource> = self
            .sources
            .iter()
            .enumerate()
            .filter(|(index, s)| s.header().is_none() && wanted(*index))
            .map(|(_, s)| s)
            .collect();
        let locations: Vec<&Location> = closed.iter().map(|s| &s.location).collect();
        // Every error stops: what is read is there.
        let reading = Reading {
            records: self.records,
            stops: |_| true,
            gives_up: false,
        };
        let headers = header::read_all(sources, &locations, reading, &|_, _| Ok(()))
            .and_then(|headers| headers.into_iter().collect::<Result<Vec<_>, _>>())
            .map_err(|error| beside(self.redirected.as_deref(), error))?;
        for (source, header) in closed.iter().zip(headers) {
            self.set(source, header);
        }
        Ok(())
    }

    /// Fills what is not known yet of the source at `index` from its file,
    /// opened by a caller that is about to read its points (IO-47). Does
    /// nothing when it is all known.
    ///
    /// # Errors
    ///
    /// Those of [`LasFile::crs`]; an index beyond the sources; a file that is
    /// not that source.
    pub fn fill(&self, index: usize, file: &LasFile) -> Result<(), Error> {
        let source = self.sources.get(index);
        let Some(source) = source.filter(|s| s.location == *file.location()) else {
            return Err(Error::Catalog {
                reason: format!("{} is not its source {index}", file.location()),
            });
        };
        if !source.is_filled() {
            self.set(source, SourceHeader::of(file, self.records)?);
        }
        Ok(())
    }

    /// Opens the file of the source at `index` to read its points: one that is
    /// remote without a request when the catalog kept its header (D74), which
    /// it does unless its records are long. A file that was not opened yet
    /// fills its source ([`fill`](Self::fill)).
    ///
    /// A remote file that was replaced since the catalog read its header is an
    /// error of the first read whose answer shows it (IO-1, D219): by another
    /// length, or by another `ETag` or `Last-Modified` and other first bytes.
    /// One whose server sends neither is read with the old header when it has
    /// the same length, without a word.
    ///
    /// What the file
    /// [tolerated](LasFile::warnings) until now is among the
    /// [`warnings`](Self::warnings) of the catalog.
    ///
    /// # Errors
    ///
    /// Those of [`LasFile::open`] and [`fill`](Self::fill); an EPT dataset,
    /// whose tiles are read from it ([`CatalogSource::ept`]).
    pub fn open(&self, index: usize, sources: &ByteSources) -> Result<LasFile, Error> {
        let source = self.sources.get(index).filter(|s| s.ept.is_none());
        let Some(source) = source else {
            return Err(Error::Catalog {
                reason: format!("its source {index} is no file"),
            });
        };
        let bytes = header::open(sources, &source.location)?;
        if let Some(header) = source.header() {
            header.expect(&bytes);
            if let Some(file) = &header.file {
                return LasFile::from_header(bytes, file);
            }
        }
        let file = guarded(&source.location, || LasFile::open(bytes))
            .map_err(|error| beside(self.redirected.as_deref(), error))?;
        self.fill(index, &file)?;
        Ok(file)
    }

    /// Keeps the header of a source, with its warnings, unless another thread
    /// did.
    fn set(&self, source: &CatalogSource, header: SourceHeader) {
        if source.header.set(header).is_ok() {
            source.warn(&mut self.gathered());
        }
    }

    fn gathered(&self) -> MutexGuard<'_, Gathered> {
        self.warnings.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What was tolerated so far, when the catalog was built and in the
    /// sources opened since, at most
    /// [`MAX_WARNINGS_PER_KIND`](crate::MAX_WARNINGS_PER_KIND) of each kind
    /// over the whole catalog. What it gave once stays, at the same place:
    /// filling sources only adds to its end, so that a caller that reported
    /// `n` warnings reports those after the first `n`. Those of an EPT dataset
    /// ([`EptDataset::warnings`]) are among them, also those of the tiles
    /// read since.
    pub fn warnings(&self) -> Vec<Warning> {
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        let Told {
            all,
            own,
            of_datasets,
        } = &mut *told;
        let mut add = |from: &mut usize, kept: &[Warning]| {
            all.extend(kept.iter().skip(*from).cloned());
            *from = kept.len().max(*from);
        };
        add(own, self.gathered().kept());
        let datasets = self.sources.iter().filter_map(CatalogSource::ept);
        for (index, dataset) in datasets.enumerate() {
            if of_datasets.len() == index {
                of_datasets.push(0);
            }
            add(&mut of_datasets[index], &dataset.kept_warnings());
        }
        all.clone()
    }

    /// What is counted over the sources known so far: for each kind of
    /// warning that occurred more often than [`warnings`](Self::warnings)
    /// gives it, how many more, and, when the CRS differ, the warning of
    /// DM-39. These change as sources are filled and the tiles of a dataset
    /// read: a caller reports them once, at the end.
    pub fn totals(&self) -> Vec<Warning> {
        let mut totals: Vec<Warning> = self.gathered().omitted().collect();
        for dataset in self.sources.iter().filter_map(CatalogSource::ept) {
            totals.extend(dataset.warning_totals());
        }
        totals.extend(self.mixed_crs());
        totals
    }

    /// The warning of DM-39: how many of the sources whose CRS is known have
    /// another than the first source, none being another than any, as in
    /// lasR. Nothing is said while that of the first is not known.
    pub fn mixed_crs(&self) -> Option<Warning> {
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
    /// file; of an EPT dataset its `boundsConforming`, else the cube of its
    /// octree (IO-42). Points may lie outside (V28).
    pub fn bounds(&self) -> BoundingBox {
        self.bounds
    }

    /// The lowest and highest Z declared, unchecked; `None` until the file is
    /// opened when a VPC does not say.
    pub fn z(&self) -> Option<[f64; 2]> {
        self.declared_z
            .or_else(|| self.header().map(|h| [h.bounds[2], h.bounds[5]]))
    }

    /// The number of points: from the VPC, else from the header, or from
    /// `ept.json`, which alone may not say: then `None` (D95).
    pub fn point_count(&self) -> Option<u64> {
        self.point_count
    }

    /// Whether the header of a file gave the [`point_count`](Self::point_count): a VPC
    /// can say too few, and so can `ept.json`.
    pub fn is_counted(&self) -> bool {
        self.is_counted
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

    /// The version of LAS of the file; `None` until it is opened, and for an
    /// EPT dataset, which is no file (CL-4).
    pub fn version(&self) -> Option<(u8, u8)> {
        self.header().and_then(|h| h.version)
    }

    /// The EPT dataset that the source is, open: its tiles are read from it.
    pub fn ept(&self) -> Option<&EptDataset> {
        self.ept.as_deref()
    }

    /// The point format of the file, or of the probe tile of an EPT dataset
    /// (IO-38), as are the schema, the scales and the records; `None` until
    /// it is opened.
    pub fn point_format(&self) -> Option<PointFormat> {
        self.header().map(|h| h.point_format)
    }

    /// The encoding of the GPS times of the file, or of the probe tile of an
    /// EPT dataset, as
    /// [`Header::gps_encoding`](lasrust_core::cloud::Header::gps_encoding) gives
    /// it: `None` when its point format has no GPS time, and until the file
    /// is opened, which [`point_format`](Self::point_format) tells apart. One
    /// file is not written from sources of both encodings (IO-27, D137).
    pub fn gps_encoding(&self) -> Option<GpsTimeType> {
        self.header().and_then(|h| h.gps_encoding)
    }

    /// The headers of the variable-length records of the file, then of the
    /// extended ones, each in file order; `None` until it is opened, and in a
    /// catalog that was not built with them
    /// ([`Catalog::build_with_records`]).
    pub fn records(&self) -> Option<&[RecordHeader]> {
        self.header()?.records.as_deref()
    }

    /// The schema of the points; `None` until the file is opened.
    pub fn schema(&self) -> Option<&Arc<Schema>> {
        self.header().map(|h| &h.schema)
    }

    /// The scales and offsets of X, Y and Z; `None` until the file is opened.
    pub fn scaling(&self) -> Option<[Scaling; 3]> {
        self.schema().map(|s| s.coordinates())
    }

    /// Whether the header has more extra-bytes descriptors than are read
    /// ([`WarningKind::ExtraBytesNotRead`], D166): an attribute that the schema
    /// lacks may be one of these. Of an EPT dataset, that of its probe tile. The
    /// warnings of the catalog, which are bounded, do not say it of every source.
    /// `false` when the file was not opened yet.
    pub fn has_unread_descriptors(&self) -> bool {
        let left = |w: &Warning| matches!(w.kind, WarningKind::ExtraBytesNotRead { .. });
        match self.ept() {
            Some(dataset) => dataset.probe().1.warnings().iter().any(left),
            None => self.header().is_some_and(|h| h.warnings.iter().any(left)),
        }
    }

    /// Whether the header of the file was read, so that everything is known.
    pub fn is_filled(&self) -> bool {
        self.header().is_some()
    }

    fn header(&self) -> Option<&SourceHeader> {
        self.header.get()
    }

    /// The warnings of the header, and where it contradicts the VPC: a stale
    /// VPC, whose values stand.
    fn warn(&self, warnings: &mut Gathered) {
        let Some(header) = self.header() else { return };
        for warning in &header.warnings {
            warnings.push(warning.clone());
        }
        let mut push = |kind| {
            warnings.push(Warning {
                location: self.location.clone(),
                kind,
            });
        };
        if let (Some(declared), Some(held)) = (self.point_count, header.point_count)
            && declared != held
        {
            push(WarningKind::VpcCountDiffers { declared, held });
        }
        if let Some(kind) = self.bounds_differ(header) {
            push(kind);
        }
        if let (Some(declared), Some(held)) = (&self.declared_crs, &header.crs)
            && contradict(declared.info(), held.info())
        {
            push(WarningKind::VpcCrsDiffers {
                declared: describe(declared.info()),
                held: describe(held.info()),
            });
        }
    }

    /// The edge of the box of the VPC that is the farthest from that of the
    /// header, when it is farther than about a centimetre: 0.01 of a linear
    /// unit, 1e-7 of a degree. lasR writes `proj:bbox` with 3 decimals
    /// whatever the unit, which moves an edge by half a millimetre or by up
    /// to 55 m.
    fn bounds_differ(&self, header: &SourceHeader) -> Option<WarningKind> {
        let [xmin, ymin, zmin, xmax, ymax, zmax] = header.bounds;
        let kind = [header.crs.as_deref(), self.declared_crs.as_deref()]
            .into_iter()
            .find_map(|crs| crs?.info().horizontal_kind);
        // Without a CRS, coordinates that can be degrees are taken for some.
        let degrees = kind.map_or(
            [xmin, xmax].iter().all(|x| x.abs() <= 360.0)
                && [ymin, ymax].iter().all(|y| y.abs() <= 90.0),
            |kind| kind == CrsKind::Geographic,
        );
        // A little more than the round number, for the last bits of the
        // difference of two edges.
        const LINEAR: f64 = 0.010_01;
        let xy = if degrees { 1.001e-7 } else { LINEAR };
        let b = self.bounds;
        let mut edges = vec![
            ("xmin", b.xmin(), xmin, xy),
            ("ymin", b.ymin(), ymin, xy),
            ("xmax", b.xmax(), xmax, xy),
            ("ymax", b.ymax(), ymax, xy),
        ];
        if let Some([low, high]) = self.declared_z {
            edges.extend([("zmin", low, zmin, LINEAR), ("zmax", high, zmax, LINEAR)]);
        }
        edges
            .into_iter()
            .map(|(edge, declared, held, tolerance)| {
                let kind = WarningKind::VpcBoundsDiffer {
                    edge,
                    declared: declared.to_bits(),
                    held: held.to_bits(),
                };
                let far = (declared - held).abs() / tolerance;
                // An edge that is not a number is the farthest.
                (if far.is_nan() { f64::INFINITY } else { far }, kind)
            })
            .filter(|(far, _)| *far > 1.0)
            .max_by(|(a, _), (b, _)| a.total_cmp(b))
            .map(|(_, kind)| kind)
    }
}

/// Whether two CRS cannot be one: their horizontal codes differ, or, where
/// one has none, the kinds or the linear units of their horizontal parts; or
/// their vertical codes do, or one has a vertical code and the other no
/// vertical part. What one of them does not say contradicts nothing: PDAL
/// gives a CRS an "unknown" vertical part, without a code.
fn contradict(a: &CrsInfo, b: &CrsInfo) -> bool {
    if a.kind.is_none() || b.kind.is_none() {
        return false;
    }
    let horizontal = if let (Some(a), Some(b)) = (a.horizontal, b.horizontal) {
        a != b
    } else {
        let kinds = a.horizontal_kind.zip(b.horizontal_kind);
        let units = a.linear_unit.as_ref().zip(b.linear_unit.as_ref());
        kinds.is_some_and(|(a, b)| a != b)
            // The foot and the US survey foot differ by 2e-6; the digits
            // that writers give one unit, by less than 1e-9.
            || units.is_some_and(|(a, b)| (a.factor / b.factor - 1.0).abs() > 1e-7)
    };
    // Whether the vertical code of one stands against the other.
    let against = |one: &CrsInfo, other: &CrsInfo| {
        one.vertical.is_some()
            && one.vertical != other.vertical
            && (other.vertical.is_some() || other.kind != Some(CrsKind::Compound))
    };
    horizontal || against(a, b) || against(b, a)
}

/// Whether two sources have the same CRS (DM-39). lasR compares the code and
/// the text of the WKT, which GDAL makes for a CRS of GeoTIFF keys. Here two
/// WKT are the same when their texts are; two CRS of keys or codes when the
/// codes, the kind and the unit are, or else, for user-defined keys, when the
/// contents of the key records are; and a WKT and keys are never the same. The unit of
/// the heights does not count.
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
        _ if a.info().code.is_some() => {
            let but_heights = |crs: &Crs| CrsInfo {
                vertical_unit: None,
                ..crs.info().clone()
            };
            but_heights(a) == but_heights(b)
        }
        (CrsSource::GeoKeys(a), CrsSource::GeoKeys(b)) => a
            .iter()
            .map(|r| (r.record_id, &r.payload))
            .eq(b.iter().map(|r| (r.record_id, &r.payload))),
        _ => false,
    }
}

/// The `.las` and `.laz` files of a directory, in any case of the extension,
/// in the byte order of their names. A directory of such a name is passed
/// over; a link to nothing is not, and fails when it is opened. A directory
/// that cannot be listed to its end gives none: what came first would pass for
/// all of it.
fn list(directory: &LocalPath) -> Result<Vec<PathBuf>, Error> {
    let entries = std::fs::read_dir(directory.on_disk())
        .map_err(|error| file_error(directory.given(), error))?;
    of_entries(directory, entries.map(|entry| Ok(entry?.file_name())))
}

/// [`list`], of the names of the entries.
fn of_entries(
    directory: &LocalPath,
    entries: impl Iterator<Item = io::Result<OsString>>,
) -> Result<Vec<PathBuf>, Error> {
    let mut names = Vec::new();
    for name in entries {
        let name = name.map_err(|error| file_error(directory.given(), error))?;
        let is_las = Path::new(&name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("las") || e.eq_ignore_ascii_case("laz"));
        if is_las && !directory.on_disk().join(&name).is_dir() {
            names.push(name);
        }
    }
    names.sort_unstable_by(|a, b| a.as_encoded_bytes().cmp(b.as_encoded_bytes()));
    Ok((names.into_iter())
        .map(|n| directory.given().join(n))
        .collect())
}

/// The files of a catalog, in its order.
struct Files<'a> {
    locations: &'a [&'a Location],
    /// Whether the headers of their records are kept.
    records: bool,
    /// Whether a file that cannot be read keeps its error in its place, and
    /// a server that does not answer is given up.
    goes_on: bool,
}

impl Files<'_> {
    /// Checks that they are distinct, then reads the headers of those that are
    /// `wanted`, by their index: for each file its header, its error, or
    /// `None` when nothing is wrong with it and it is not wanted.
    ///
    /// # Errors
    ///
    /// Those of [`distinct`](Self::distinct); then that of the first file that
    /// cannot be read, or, when this goes on, that says that the run has ended
    /// ([`Error::ended_run`]).
    fn open(
        &self,
        sources: &ByteSources,
        wanted: &dyn Fn(usize) -> bool,
        accept: &dyn Fn(usize, &SourceHeader) -> Result<(), Error>,
    ) -> Result<Vec<Option<Read>>, Error> {
        let mut found = self.distinct()?;
        let opened: Vec<usize> = (0..found.len())
            .filter(|&index| found[index].is_none() && wanted(index))
            .collect();
        let locations: Vec<&Location> = opened.iter().map(|&i| self.locations[i]).collect();
        let reading = Reading {
            records: self.records,
            stops: if self.goes_on {
                Error::ended_run
            } else {
                |_: &Error| true
            },
            gives_up: self.goes_on,
        };
        let headers = header::read_all(sources, &locations, reading, &|at, header| {
            accept(opened[at], header)
        })?;
        for (index, header) in opened.into_iter().zip(headers) {
            found[index] = Some(header);
        }
        Ok(found)
    }

    /// Refuses two sources that are one file (D73), asking the file system
    /// about the local ones and opening none. When this goes on, a file that
    /// does not exist or is not a regular file has its error in its place.
    ///
    /// # Errors
    ///
    /// The first file, in this order, that is one before it, or, unless this
    /// goes on, that does not exist or is not a regular file.
    fn distinct(&self) -> Result<Vec<Option<Read>>, Error> {
        let mut files = HashMap::new();
        let mut found = Vec::with_capacity(self.locations.len());
        for &location in self.locations {
            let identity = match header::identity(location) {
                Err(error) if self.goes_on => {
                    found.push(Some(Err(error)));
                    continue;
                }
                identity => identity?,
            };
            if let Some(first) = files.insert(identity, location) {
                return Err(Error::SameFile {
                    first: first.to_string(),
                    second: location.to_string(),
                });
            }
            found.push(None);
        }
        Ok(found)
    }
}

/// Gathers the sources of a catalog in their order.
#[derive(Default)]
struct Builder {
    sources: Vec<CatalogSource>,
    warnings: Gathered,
    /// Whether a source was left out for holding no point.
    empty: bool,
    redirected: Option<String>,
    /// An `ept.json` in a directory given, which is passed over.
    ept: Option<PathBuf>,
    /// The sources that could not be read, when the catalog goes on past them.
    unreadable: Vec<Unreadable>,
}

impl Builder {
    /// The sources of the inputs of a run; `goes_on` past those that cannot
    /// be read.
    fn of(
        inputs: &[Location],
        sources: &ByteSources,
        options: CatalogOptions,
        goes_on: bool,
    ) -> Result<Self, Error> {
        let mut kinds = Vec::with_capacity(inputs.len());
        // The error of each input that is left out, before any is opened.
        let mut errors = Vec::with_capacity(inputs.len());
        for input in inputs {
            let (kind, error) = Input::of_given(input, goes_on)?;
            kinds.push(kind);
            errors.push(error);
        }
        let alone = |kind| kinds.contains(&kind) && inputs.len() > 1;
        if alone(Input::Vpc) {
            return Err(Error::Catalog {
                reason: "a .vpc file is the only input of a run: it cannot be mixed with files, \
                         directories, EPT datasets or another one"
                    .into(),
            });
        }
        if let ([location], [Input::Vpc]) = (inputs, &kinds[..]) {
            return Self::from_vpc(location, sources, options.records, goes_on);
        }
        let mut files = Vec::new();
        // The datasets, and the directories that are left out with their errors, each
        // with the number of files that come before it.
        let mut others = Vec::new();
        let mut datasets = HashMap::new();
        // Those that a directory holds, whose names are no one's typing.
        let mut listed = HashSet::new();
        let mut beside_files = None;
        for ((location, kind), error) in inputs.iter().zip(&kinds).zip(errors) {
            match (kind, location) {
                (Input::Directory, Location::Local(path)) => {
                    let found = match error.map_or_else(|| list(path), Err) {
                        Err(error) if goes_on => {
                            others.push((files.len(), location.clone(), Some(error)));
                            continue;
                        }
                        found => found?,
                    };
                    let ept = path.renamed(|path| path.join("ept.json"));
                    if beside_files.is_none() && ept.on_disk().is_file() {
                        beside_files = Some(ept.given().to_owned());
                    }
                    let found = found.into_iter().inspect(|file| {
                        listed.insert(file.clone());
                    });
                    files.extend(found.map(|file| Location::Local(path.renamed(|_| file))));
                }
                (Input::File, _) => files.push(location.clone()),
                (Input::Ept, _) => {
                    // One that is not there says so when it is opened.
                    if let Ok(identity) = header::identity(location)
                        && let Some(first) = datasets.insert(identity, location)
                    {
                        return Err(Error::SameFile {
                            first: first.to_string(),
                            second: location.to_string(),
                        });
                    }
                    others.push((files.len(), location.clone(), None));
                }
                _ => {}
            }
        }
        let of_listed = |error| match error {
            Error::File {
                path,
                range: None,
                error,
            } if listed.contains(&path) => Error::Listed { path, error },
            error => error,
        };
        let locations: Vec<&Location> = files.iter().collect();
        let read = Files {
            locations: &locations,
            records: options.records,
            goes_on,
        };
        // Bounds that are none are the fault of a file, told in its turn.
        let accept = |index: usize, header: &SourceHeader| match header.point_count {
            Some(0) => Ok(()),
            _ => header.horizontal(locations[index]).map(drop),
        };
        let headers = read.open(sources, &|_| true, &accept).map_err(of_listed)?;
        let mut builder = Self {
            ept: beside_files,
            ..Self::default()
        };
        let mut others = others.into_iter().peekable();
        let other = |builder: &mut Self, location: Location, error| match error {
            Some(error) => {
                builder.leave_unread(location, error);
                Ok(())
            }
            None => builder.add_ept(location, sources, options, goes_on),
        };
        for (index, (location, header)) in files.into_iter().zip(headers).enumerate() {
            while let Some((_, location, error)) = others.next_if(|(at, ..)| *at == index) {
                other(&mut builder, location, error)?;
            }
            let header = match header {
                Some(Ok(header)) => header,
                Some(Err(error)) => {
                    builder.leave_unread(location, of_listed(error));
                    continue;
                }
                // Not reached: every file is opened.
                None => continue,
            };
            builder.push(location, header.point_count, |location| {
                Ok(CatalogSource {
                    bounds: header.horizontal(&location)?,
                    location,
                    point_count: header.point_count,
                    is_counted: true,
                    declared_z: None,
                    declared_crs: None,
                    declared_index: None,
                    header: OnceLock::from(header),
                    ept: None,
                })
            })?;
        }
        for (_, location, error) in others {
            other(&mut builder, location, error)?;
        }
        Ok(builder)
    }

    /// Adds an EPT dataset (IO-37): one source, with everything
    /// known. Its bounds are those of IO-42, which hold no more than numbers
    /// in order once `ept.json` was read. A panic is an error that names the
    /// tile or the `ept.json` (EN-43).
    fn add_ept(
        &mut self,
        location: Location,
        sources: &ByteSources,
        options: CatalogOptions,
        goes_on: bool,
    ) -> Result<(), Error> {
        let opened = guarded(&location, || {
            if let Location::Local(path) = &location {
                header::regular(path)?;
            }
            let dataset = EptDataset::open_unless_empty(sources, &location, options.missing)?;
            dataset
                .map(|dataset| Ok((SourceHeader::of_ept(&dataset, options.records)?, dataset)))
                .transpose()
        });
        let opened = match opened {
            Err(error) if goes_on && !error.ended_run() => {
                self.leave_unread(location, error);
                return Ok(());
            }
            opened => opened?,
        };
        match opened {
            None => {
                self.leave_out(location);
                Ok(())
            }
            Some((header, dataset)) => self.push(location, header.point_count, |location| {
                Ok(CatalogSource {
                    bounds: header.horizontal(&location)?,
                    location,
                    point_count: header.point_count,
                    is_counted: false,
                    declared_z: None,
                    declared_crs: None,
                    declared_index: None,
                    header: OnceLock::from(header),
                    ept: Some(Box::new(dataset)),
                })
            }),
        }
    }

    /// The catalog of a `.vpc` file (IO-46).
    fn from_vpc(
        base: &Location,
        sources: &ByteSources,
        records: bool,
        goes_on: bool,
    ) -> Result<Self, Error> {
        let source = sources.open(base)?;
        let most = if base.is_remote() {
            sources.settings().max_vpc_bytes
        } else {
            MAX_VPC
        };
        let bytes = source.read_all_metadata(most).map_err(|error| {
            if !base.is_remote() {
                return error;
            }
            error.advising(
                "raise the setting max_vpc_bytes, or download the file and give the local one",
            )
        })?;
        // It is parsed once: not kept beside what is made of it (IO-11).
        sources.forget_metadata(&source);
        let redirected = was_redirected(&source).then(|| base.to_string());
        let invalid = |fault: vpc::VpcFault| Error::InvalidVpc {
            location: base.to_string(),
            feature: fault.feature,
            reason: fault.reason,
        };
        let vpc = vpc::parse(&bytes).map_err(invalid)?;
        drop(bytes);
        let declared = vpc.warnings(base);
        let mut items = Vec::with_capacity(vpc.items.len());
        for (number, item) in (1u64..).zip(vpc.items) {
            let fault = |reason| {
                invalid(vpc::VpcFault {
                    feature: Some(number),
                    reason,
                })
            };
            let location = base
                .resolve(&as_reference(base, &item.href))
                .map_err(|e| fault(format!("its href cannot be used: {e}")))?;
            // Whatever the spelling, and whatever the byte sources open: S3
            // is asked with the credentials of the user (D106). The base is
            // the location given, also when a redirect answered it.
            if let (Location::Http(_), Location::S3 { .. }) = (base, &location) {
                return Err(fault(format!(
                    "its file is {location}; an S3 location, which is read with your own \
                     credentials, is followed only from a virtual point cloud on this machine or \
                     on S3: download this one first if you trust it"
                )));
            }
            let is_ept = match &location {
                Location::Local(path) => path.given().ends_with("ept.json"),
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
        // file is opened now. So is that of a feature that counts no point,
        // which may be stale (D72): the parser gives it no bounds. All are
        // when one that cannot be read is to be left out.
        let incomplete = |item: &vpc::VpcItem| item.bounds.is_none() || item.point_count.is_none();
        let locations: Vec<&Location> = items.iter().map(|(location, _)| location).collect();
        let read = Files {
            locations: &locations,
            records,
            goes_on,
        };
        let accept = |index: usize, header: &SourceHeader| match items[index].1.bounds {
            // An empty file is not looked at, unless the VPC counts points in it.
            None if header.point_count > Some(0) || items[index].1.point_count > Some(0) => {
                header.horizontal(locations[index]).map(drop)
            }
            _ => Ok(()),
        };
        let wanted = |index: usize| goes_on || incomplete(&items[index].1);
        let headers = read
            .open(sources, &wanted, &accept)
            .map_err(|error| beside(redirected.as_deref(), error))?;
        let mut builder = Self {
            redirected,
            ..Self::default()
        };
        for warning in declared {
            builder.warnings.push(warning);
        }
        for ((location, item), header) in items.into_iter().zip(headers) {
            let header = match header.transpose() {
                Ok(header) => header,
                Err(error) => {
                    let error = beside(builder.redirected.as_deref(), error);
                    builder.leave_unread(location, error);
                    continue;
                }
            };
            let held = header.as_ref().and_then(|h| h.point_count).unwrap_or(0);
            let declared = item.point_count.filter(|&n| n > 0);
            let count = Some(declared.unwrap_or(held));
            if item.point_count == Some(0) && held > 0 {
                builder.warnings.push(Warning {
                    location: location.clone(),
                    kind: WarningKind::VpcCountDiffers { declared: 0, held },
                });
            }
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
                    is_counted: declared.is_none(),
                    declared_z: item.z,
                    declared_crs: item.crs,
                    declared_index: item.indexed,
                    header: header.map(OnceLock::from).unwrap_or_default(),
                    ept: None,
                })
            })?;
        }
        Ok(builder)
    }

    /// Adds the source that `make` gives, or leaves it out with a warning
    /// when it holds no point: its bounds are then not looked at, since those
    /// of an empty file mean nothing.
    fn push(
        &mut self,
        location: Location,
        point_count: Option<u64>,
        make: impl FnOnce(Location) -> Result<CatalogSource, Error>,
    ) -> Result<(), Error> {
        if point_count == Some(0) {
            self.leave_out(location);
            return Ok(());
        }
        let source = make(location)?;
        source.warn(&mut self.warnings);
        self.sources.push(source);
        Ok(())
    }

    /// Leaves out a source of zero points, with a warning (IO-44).
    fn leave_out(&mut self, location: Location) {
        self.empty = true;
        self.warnings.push(Warning {
            location,
            kind: WarningKind::NoPoints,
        });
    }

    /// Leaves out a source that cannot be read, with its error (D104).
    fn leave_unread(&mut self, location: Location, error: Error) {
        self.unreadable.push(Unreadable { location, error });
    }

    /// The catalog of what could be read, beside what could not.
    fn finish_readable(mut self, records: bool) -> Result<Readable, Error> {
        let unreadable = std::mem::take(&mut self.unreadable);
        if self.sources.is_empty() && !unreadable.is_empty() {
            return Ok(Readable {
                catalog: None,
                unreadable,
                gathered: self.warnings,
            });
        }
        Ok(Readable {
            catalog: Some(self.finish(records, true)?),
            unreadable,
            gathered: Gathered::default(),
        })
    }

    /// The catalog of the sources. Point counts whose sum is too large are an
    /// error, or, when this `goes_on`, a sum that is not known, with a warning:
    /// one wrong header would else hide every other source (D104).
    fn finish(mut self, records: bool, goes_on: bool) -> Result<Catalog, Error> {
        let error = |reason: &str| Error::Catalog {
            reason: reason.into(),
        };
        let mut bounds: Option<BoundingBox> = None;
        let mut point_count = Some(0u64);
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
            point_count = match point_count.zip(source.point_count) {
                None => None,
                Some((sum, more)) => match sum.checked_add(more) {
                    None if goes_on => {
                        self.warnings.push(Warning {
                            location: source.location.clone(),
                            kind: WarningKind::PointCountsTooLarge,
                        });
                        None
                    }
                    None => {
                        return Err(error(
                            "the point counts of the sources add up to 2^64 or more",
                        ));
                    }
                    sum => sum,
                },
            };
        }
        let bounds = bounds.ok_or_else(|| {
            if self.empty {
                return error("there is nothing to read: every source holds zero points");
            }
            let nothing = "there is nothing to read: the inputs hold no LAS or LAZ file";
            match self.ept {
                None => error(nothing),
                Some(ept) => error(&format!(
                    "{nothing}; an EPT dataset is read when its ept.json is given: {}",
                    ept.display()
                )),
            }
        })?;
        Ok(Catalog {
            sources: self.sources,
            bounds,
            point_count,
            warnings: Mutex::new(self.warnings),
            told: Mutex::default(),
            redirected: self.redirected,
            records,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The errors that end a run and not the catalog of `lasrust info`, and those
    /// that end both (CL-4).
    #[test]
    fn what_ends_a_run_and_not_the_catalog() {
        use crate::error::Failure;
        use crate::location::Url;
        let url = || Box::new(Url::parse("http://host/a.las").unwrap());
        let text = || "x".to_owned();
        let request = |failure| Error::Request {
            url: url(),
            range: None,
            failure,
            cause: text(),
        };
        let file = |range, error| Error::File {
            path: "a.las".into(),
            range,
            error,
        };
        let failures = [
            Failure::Throttled,
            Failure::Timeout,
            Failure::ConnectionLost,
            Failure::ConnectFailed,
            Failure::TransientStatus,
            Failure::Access,
            Failure::Final,
        ];
        let mut named: Vec<Error> = failures.map(request).into();
        named.extend([
            // No descriptor left, a disk that fails, a file that shrank.
            file(None, io::Error::from_raw_os_error(24)),
            file(Some(0..9), io::Error::from_raw_os_error(5)),
            file(Some(0..9), io::ErrorKind::UnexpectedEof.into()),
            Error::EptTooLarge {
                location: text(),
                reason: text(),
            },
            Error::EptPlaces {
                location: text(),
                reason: text(),
            },
        ]);
        named.push(Error::HeaderPanicked {
            location: Box::new(Location::local("a.las")),
            message: text(),
        });
        for error in named {
            assert!(error.concerns_run(), "{error}");
            assert!(!error.ended_run(), "{error}");
        }
        for failure in [Failure::NotFound, Failure::Refused, Failure::TooLong] {
            assert!(!request(failure).ended_run(), "{failure:?}");
        }
        let (range, message) = (None, text());
        for error in [
            Error::Cancelled {
                url: url(),
                range: None,
            },
            Error::SchedulerPanicked {
                url: url(),
                range,
                message,
            },
        ] {
            assert!(error.concerns_run() && error.ended_run(), "{error}");
        }
    }

    /// A directory whose listing fails half way gives none of its files.
    #[test]
    fn a_directory_that_is_not_listed_to_its_end() {
        let directory = Path::new("tiles");
        let names = |fails: bool| {
            let last = if fails {
                Err(io::Error::other("the drive went away"))
            } else {
                Ok("a.LAZ".into())
            };
            [Ok("b.las".into()), last, Ok("c.txt".into())]
        };
        let error = of_entries(&directory.into(), names(true).into_iter()).unwrap_err();
        assert_eq!(error.to_string(), "cannot open tiles: the drive went away");
        let found = of_entries(&directory.into(), names(false).into_iter()).unwrap();
        assert_eq!(found, [directory.join("a.LAZ"), directory.join("b.las")]);
    }
}
