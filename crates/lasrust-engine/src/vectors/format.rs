//! The formats of vector files (IO-61) behind one face: a plan, encoded features and a
//! writer, each of GeoJSON, of FlatGeobuf or of GeoPackage.

use std::io::{BufWriter, IntoInnerError};

use lasrust_core::vector::{Feature, Layer};
use lasrust_io::flatgeobuf::{self, FlatGeobufPlan, FlatGeobufWriter};
use lasrust_io::geojson::{self, GeoJsonPlan, GeoJsonWriter, VectorFormat, Written};
use lasrust_io::geopackage::{self, GeoPackagePlan, GeoPackageWriter};
use lasrust_io::{Location, Warning};

use super::write::of_file;
use crate::output::{OutputFile, OutputFiles, OutputPath, ScratchFile};
use crate::runner::{Error, WAITING_MEMORY};

/// The bytes that a file gathers before it gives them to the system.
const BUFFER: usize = 1 << 20;

/// What a FlatGeobuf or GeoPackage file of a chunk may take to be ended, of which several can
/// be at once. That of the run may take [`flatgeobuf::MEMORY`] or [`geopackage::MEMORY`].
const END_OF_CHUNK: usize = 8 << 20;

// The file of the run is ended when nothing waits any more for its turn.
const _: () = assert!(flatgeobuf::MEMORY as u64 <= WAITING_MEMORY);
const _: () = assert!(geopackage::MEMORY as u64 <= WAITING_MEMORY);

/// What a file takes while it is written and when it is ended.
pub(super) fn needs(format: VectorFormat, of_run: bool) -> u64 {
    let end = match (format, of_run) {
        (VectorFormat::GeoJson, _) | (_, true) => 0,
        (VectorFormat::FlatGeobuf | VectorFormat::GeoPackage, false) => END_OF_CHUNK,
    };
    (BUFFER + end) as u64
}

const MIXED: Error = Error::Misused("features of one format go to a file of another");

/// What every file of a layer has, and encodes its features.
#[derive(Clone, Debug)]
pub(super) enum Plan {
    GeoJson(GeoJsonPlan),
    FlatGeobuf(FlatGeobufPlan),
    GeoPackage(GeoPackagePlan),
}

/// Features encoded for a file.
#[derive(Clone, Debug)]
pub(super) enum Features {
    GeoJson(geojson::Features),
    FlatGeobuf(flatgeobuf::Features),
    GeoPackage(geopackage::Features),
}

/// A place in a file that is being written.
#[derive(Clone, Copy, Debug)]
pub(super) enum Mark {
    GeoJson(geojson::Mark),
    FlatGeobuf(flatgeobuf::Mark),
    GeoPackage(geopackage::Mark),
}

type Out = BufWriter<OutputFile>;

/// A file while it is written. The features of a FlatGeobuf file wait in a scratch file,
/// since its index stands before them (IO-70), and those of a GeoPackage file, since they
/// stand in the order of their numbers (IO-72).
#[derive(Debug)]
pub(super) enum Writer {
    GeoJson(Box<GeoJsonWriter<Out>>),
    FlatGeobuf(Box<FlatGeobufWriter<Out, ScratchFile>>),
    GeoPackage(Box<GeoPackageWriter<Out, ScratchFile>>),
}

impl Plan {
    /// That of a file by its name, whose extension says the format (IO-61). `numbered`:
    /// its features get numbers, for which a FlatGeobuf file has an attribute (D411), one
    /// without a feature too.
    pub(super) fn new(
        name: &str,
        layer: &Layer,
        numbered: bool,
    ) -> Result<Self, lasrust_io::Error> {
        let location = Location::local(name);
        Ok(match VectorFormat::of(&location)? {
            VectorFormat::GeoJson => Self::GeoJson(GeoJsonPlan::new(&location, layer.clone())),
            VectorFormat::FlatGeobuf => {
                let plan = FlatGeobufPlan::new(&location, layer.clone())?;
                Self::FlatGeobuf(if numbered { plan.with_numbers() } else { plan })
            }
            VectorFormat::GeoPackage => {
                Self::GeoPackage(GeoPackagePlan::new(&location, layer.clone())?)
            }
        })
    }

    pub(super) fn format(&self) -> VectorFormat {
        match self {
            Self::GeoJson(_) => VectorFormat::GeoJson,
            Self::FlatGeobuf(_) => VectorFormat::FlatGeobuf,
            Self::GeoPackage(_) => VectorFormat::GeoPackage,
        }
    }

    pub(super) fn warnings(&self) -> &[Warning] {
        match self {
            Self::GeoJson(plan) => plan.warnings(),
            Self::FlatGeobuf(plan) => plan.warnings(),
            Self::GeoPackage(plan) => plan.warnings(),
        }
    }

    pub(super) fn encode(&self, features: &[Feature]) -> Result<Features, lasrust_io::Error> {
        Ok(match self {
            Self::GeoJson(plan) => Features::GeoJson(plan.encode(features)?),
            Self::FlatGeobuf(plan) => Features::FlatGeobuf(plan.encode(features)?),
            Self::GeoPackage(plan) => Features::GeoPackage(plan.encode(features)?),
        })
    }

    /// Creates the file, under a temporary name.
    pub(super) fn create(&self, path: &OutputPath, files: &OutputFiles) -> Result<Writer, Error> {
        let out = files.create(path).map_err(of_file)?;
        let out = BufWriter::with_capacity(BUFFER, out);
        Ok(match self {
            Self::GeoJson(plan) => Writer::GeoJson(Box::new(GeoJsonWriter::create(plan, out)?)),
            Self::FlatGeobuf(plan) => {
                let scratch = files.scratch(path).map_err(of_file)?;
                Writer::FlatGeobuf(Box::new(FlatGeobufWriter::create(plan, out, scratch)?))
            }
            Self::GeoPackage(plan) => {
                let scratch = files.scratch(path).map_err(of_file)?;
                Writer::GeoPackage(Box::new(GeoPackageWriter::create(plan, out, scratch)?))
            }
        })
    }
}

impl Features {
    pub(super) fn count(&self) -> u64 {
        match self {
            Self::GeoJson(features) => features.count(),
            Self::FlatGeobuf(features) => features.count(),
            Self::GeoPackage(features) => features.count(),
        }
    }

    /// The bytes, also of features whose bytes were taken out.
    pub(super) fn len(&self) -> usize {
        match self {
            Self::GeoJson(features) => features.len(),
            Self::FlatGeobuf(features) => features.len(),
            Self::GeoPackage(features) => features.len(),
        }
    }

    pub(super) fn take_bytes(&mut self) -> Vec<u8> {
        match self {
            Self::GeoJson(features) => features.take_bytes(),
            Self::FlatGeobuf(features) => features.take_bytes(),
            Self::GeoPackage(features) => features.take_bytes(),
        }
    }

    pub(super) fn put_bytes(&mut self, bytes: Vec<u8>) {
        match self {
            Self::GeoJson(features) => features.put_bytes(bytes),
            Self::FlatGeobuf(features) => features.put_bytes(bytes),
            Self::GeoPackage(features) => features.put_bytes(bytes),
        }
    }

    pub(super) fn held(&self) -> usize {
        match self {
            Self::GeoJson(features) => features.held(),
            Self::FlatGeobuf(features) => features.held(),
            Self::GeoPackage(features) => features.held(),
        }
    }
}

impl Writer {
    pub(super) fn write(&mut self, features: &Features) -> Result<(), Error> {
        match (self, features) {
            (Self::GeoJson(to), Features::GeoJson(features)) => Ok(to.write(features)?),
            (Self::FlatGeobuf(to), Features::FlatGeobuf(features)) => Ok(to.write(features)?),
            (Self::GeoPackage(to), Features::GeoPackage(features)) => Ok(to.write(features)?),
            _ => Err(MIXED),
        }
    }

    pub(super) fn write_numbered(&mut self, features: &Features, first: u64) -> Result<(), Error> {
        match (self, features) {
            (Self::GeoJson(to), Features::GeoJson(features)) => {
                Ok(to.write_numbered(features, first)?)
            }
            (Self::FlatGeobuf(to), Features::FlatGeobuf(features)) => {
                Ok(to.write_numbered(features, first)?)
            }
            (Self::GeoPackage(to), Features::GeoPackage(features)) => {
                Ok(to.write_numbered(features, first)?)
            }
            _ => Err(MIXED),
        }
    }

    /// Writes each feature with its number, but for those without one.
    pub(super) fn write_as(
        &mut self,
        features: &Features,
        numbers: &[Option<u64>],
    ) -> Result<(), Error> {
        match (self, features) {
            (Self::GeoJson(to), Features::GeoJson(features)) => Ok(to.write_as(features, numbers)?),
            (Self::FlatGeobuf(to), Features::FlatGeobuf(features)) => {
                Ok(to.write_as(features, numbers)?)
            }
            (Self::GeoPackage(to), Features::GeoPackage(features)) => {
                Ok(to.write_as(features, numbers)?)
            }
            _ => Err(MIXED),
        }
    }

    pub(super) fn mark(&self) -> Mark {
        match self {
            Self::GeoJson(writer) => Mark::GeoJson(writer.mark()),
            Self::FlatGeobuf(writer) => Mark::FlatGeobuf(writer.mark()),
            Self::GeoPackage(writer) => Mark::GeoPackage(writer.mark()),
        }
    }

    pub(super) fn take_back(&mut self, mark: &Mark) -> Result<(), Error> {
        match (self, mark) {
            (Self::GeoJson(writer), Mark::GeoJson(mark)) => Ok(writer.take_back(mark)?),
            (Self::FlatGeobuf(writer), Mark::FlatGeobuf(mark)) => Ok(writer.take_back(mark)?),
            (Self::GeoPackage(writer), Mark::GeoPackage(mark)) => Ok(writer.take_back(mark)?),
            _ => Err(MIXED),
        }
    }

    /// Ends the file, which is to hold so many features. `of_run`: it is the only one that
    /// is ended now. `check` says whether to stop: the end of a FlatGeobuf or GeoPackage file can take
    /// long, and asks it (EN-45).
    pub(super) fn finish(
        self,
        features: u64,
        of_run: bool,
        check: impl FnMut() -> Result<(), Error>,
    ) -> Result<(Result<OutputFile, IntoInnerError<Out>>, Written), Error> {
        let (out, written) = match self {
            Self::GeoJson(writer) => writer.finish(features)?,
            Self::FlatGeobuf(writer) => {
                let memory = if of_run {
                    flatgeobuf::MEMORY
                } else {
                    END_OF_CHUNK
                };
                writer.finish_asking(features, memory, check)?
            }
            Self::GeoPackage(writer) => {
                let memory = if of_run {
                    geopackage::MEMORY
                } else {
                    END_OF_CHUNK
                };
                writer.finish_asking(features, memory, check)?
            }
        };
        // Nothing is left in it: `finish` flushed it.
        Ok((out.into_inner(), written))
    }
}
