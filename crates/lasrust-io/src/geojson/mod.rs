//! Writing GeoJSON files (5.12, IO-61, IO-62), from the layers and features of
//! [`lasrust_core::vector`].
//!
//! A file is written in three steps, as a LAS file is ([`las`](crate::las)):
//!
//! 1. [`GeoJsonPlan::new`] writes the head from the layer, and says what is
//!    lost of the CRS.
//! 2. [`GeoJsonPlan::encode`] checks features and turns them into the bytes the
//!    file will hold, on any thread.
//! 3. [`GeoJsonWriter`] writes them in their order, and keeps nothing of
//!    them, however many there are. It can give
//!    features their numbers, which are known only then (ST-30), and take back
//!    those of a chunk that failed (D212).
//!
//! A file that was not written to its end is no JSON, and a reader refuses it.
//!
//! Each number is the shortest decimal that gives the same `f64` back; one
//! computed as `f32` is given as [`shortest`](lasrust_core::vector::shortest). A
//! real number has a point or an exponent always, or GDAL would take an
//! attribute whose values happen to be whole for one of integers.
//!
//! The number of a feature is its member `id` and the last of its attributes (D456): of the
//! member GDAL makes the feature's own number, and shows it in no column.

mod crs;

use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;

use lasrust_core::grid::BoundingBox;
use lasrust_core::vector::{Feature, FieldValue, Geometry, Layer, Polygon, Position};

use crate::error::Error;
use crate::location::Location;
use crate::warning::{Warning, WarningKind};

/// How the line of a feature starts. Its number comes next.
const START: &str = "{\"type\":\"Feature\",";
/// What stands after the attributes of a feature, and nowhere before: a quote inside of a
/// text has a `\` before it, and one that ends a text no name after it.
const GEOMETRY: &[u8] = b"},\"geometry\":{\"type\":\"";
/// What stands before each feature but the first of a file.
const BETWEEN: &[u8] = b",\n";
/// What stands after the last.
const END: &[u8] = b"\n]\n}\n";

/// What GDAL allows the JSON of one feature to hold in its memory, unless
/// `OGR_GEOJSON_MAX_OBJ_SIZE` is set: it does not open a file with a larger one
/// (V432).
const MOST_OF_GDAL: u64 = 200 << 20;

/// The format of a vector output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VectorFormat {
    /// GeoJSON, `.geojson`.
    GeoJson,
    /// FlatGeobuf, `.fgb` ([`flatgeobuf`](crate::flatgeobuf)).
    FlatGeobuf,
    /// GeoPackage, `.gpkg` ([`geopackage`](crate::geopackage)).
    GeoPackage,
}

impl VectorFormat {
    /// The format that the extension of a name asks for (IO-61), in small or
    /// capital letters.
    ///
    /// # Errors
    ///
    /// Any other extension, or none.
    pub fn of(location: &Location) -> Result<Self, Error> {
        let name = match location {
            Location::Local(path) => path.given().to_owned(),
            other => other.to_string().into(),
        };
        Self::of_name(&name).map_err(|reason| refused(location, reason))
    }

    /// As [`of`](Self::of) the name of a local file, which can still have tags in it.
    ///
    /// # Errors
    ///
    /// Any other extension, or none: why, for a message that names the file.
    pub fn of_name(name: &Path) -> Result<Self, String> {
        let extension = name
            .extension()
            .map(|extension| extension.to_string_lossy().to_lowercase());
        let found = match extension.as_deref() {
            Some("geojson") => return Ok(Self::GeoJson),
            Some("fgb") => return Ok(Self::FlatGeobuf),
            Some("gpkg") => return Ok(Self::GeoPackage),
            Some(other) => format!(".{other} is no format of vector outputs"),
            None => "its name has no extension, which says the format".into(),
        };
        Err(format!(
            "{found}: write .geojson (GeoJSON), .fgb (FlatGeobuf) or .gpkg (GeoPackage)"
        ))
    }
}

fn refused(location: &Location, reason: String) -> Error {
    Error::VectorNotWritten {
        location: location.to_string(),
        reason,
    }
}

#[derive(Debug)]
struct Plan {
    location: Location,
    layer: Layer,
    head: Vec<u8>,
    /// The names of the attributes, as JSON with a colon.
    names: Vec<Vec<u8>>,
    /// That of the attribute that holds the number of a feature, with its colon.
    number: Vec<u8>,
    warnings: Vec<Warning>,
}

impl Plan {
    fn failed(&self, reason: String) -> Error {
        refused(&self.location, reason)
    }

    fn io(&self, error: io::Error) -> Error {
        Error::Output {
            location: self.location.to_string(),
            error,
        }
    }
}

/// Everything about a GeoJSON file that is known before its first feature.
#[derive(Clone, Debug)]
pub struct GeoJsonPlan(Arc<Plan>);

impl GeoJsonPlan {
    /// The file at `location` of a layer.
    pub fn new(location: &Location, layer: Layer) -> Self {
        let (crs, lost) = crs::name(layer.crs());
        let mut head = b"{\n\"type\":\"FeatureCollection\",\n\"name\":".to_vec();
        text(&mut head, layer.name());
        head.extend_from_slice(b",\n");
        if let Some(name) = crs {
            head.extend_from_slice(b"\"crs\":{\"type\":\"name\",\"properties\":{\"name\":");
            text(&mut head, &name);
            head.extend_from_slice(b"}},\n");
        }
        head.extend_from_slice(b"\"features\":[");
        let json = |name: &str| {
            let mut out = Vec::new();
            text(&mut out, name);
            out.push(b':');
            out
        };
        let names = layer.fields().iter().map(|field| json(&field.name));
        Self(Arc::new(Plan {
            location: location.clone(),
            head,
            names: names.collect(),
            number: json(&layer.number_name()),
            warnings: lost
                .map(|reason| Warning {
                    location: location.clone(),
                    kind: WarningKind::CrsNotWritten { reason },
                })
                .into_iter()
                .collect(),
            layer,
        }))
    }

    /// The layer.
    pub fn layer(&self) -> &Layer {
        &self.0.layer
    }

    /// What of the layer the file does not hold.
    pub fn warnings(&self) -> &[Warning] {
        &self.0.warnings
    }

    /// Encodes features, which can wait as [`Features`] until those before them
    /// are written.
    ///
    /// # Errors
    ///
    /// A feature that departs from the layer ([`Layer::check`]); a number above
    /// 2⁶³ − 1, which GDAL reads as that one (V431).
    pub fn encode(&self, features: &[Feature]) -> Result<Features, Error> {
        let mut encoded = Features {
            plan: Arc::clone(&self.0),
            count: features.len() as u64,
            numbered: false,
            bounds: None,
            too_large: 0,
            length: 0,
            bytes: Vec::new(),
        };
        for (i, feature) in features.iter().enumerate() {
            self.0.layer.check(feature).map_err(|error| {
                self.0
                    .failed(format!("{error} (feature {i} of those made together)"))
            })?;
            encoded.add(feature)?;
        }
        encoded.length = encoded.bytes.len();
        Ok(encoded)
    }
}

/// Features encoded by [`GeoJsonPlan::encode`]: the bytes the file will hold,
/// but for the numbers that the writer gives. They can be kept elsewhere until
/// those before them are written.
#[derive(Clone, Debug)]
pub struct Features {
    plan: Arc<Plan>,
    count: u64,
    /// Whether one has a number of its own.
    numbered: bool,
    bounds: Option<[f64; 4]>,
    /// The features that GDAL does not read.
    too_large: u64,
    /// The bytes, and their number, which stays when they are taken out.
    length: usize,
    bytes: Vec<u8>,
}

impl Features {
    /// The number of features.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// The bytes, also of features whose bytes were taken out.
    #[expect(clippy::len_without_is_empty, reason = "no list")]
    pub fn len(&self) -> usize {
        self.length
    }

    /// Takes the bytes out, to keep them elsewhere. A writer refuses the
    /// features until they are [back](Self::put_bytes).
    pub fn take_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }

    /// Gives the bytes back that were taken out.
    pub fn put_bytes(&mut self, bytes: Vec<u8>) {
        self.bytes = bytes;
    }

    /// The memory that the bytes hold.
    pub fn held(&self) -> usize {
        self.bytes.capacity()
    }

    fn add(&mut self, feature: &Feature) -> Result<(), Error> {
        let plan = Arc::clone(&self.plan);
        self.bytes.extend_from_slice(BETWEEN);
        let out = &mut self.bytes;
        out.extend_from_slice(START.as_bytes());
        if let Some(id) = feature.id {
            self.numbered = true;
            number(&plan, id)?;
            member(out, id);
        }
        out.extend_from_slice(b"\"properties\":{");
        for (i, (name, value)) in plan.names.iter().zip(&feature.values).enumerate() {
            if i > 0 {
                out.push(b',');
            }
            out.extend_from_slice(name);
            match value {
                FieldValue::Integer(value) => {
                    out.extend_from_slice(value.to_string().as_bytes());
                }
                FieldValue::Real(value) if value.is_finite() => real(out, *value),
                FieldValue::Text(value) => text(out, value),
                FieldValue::Real(_) | FieldValue::Missing => out.extend_from_slice(b"null"),
            }
        }
        if let Some(id) = feature.id {
            attribute(&plan, out, id);
        }
        out.extend_from_slice(GEOMETRY);
        out.extend_from_slice(feature.geometry.geometry_type().name().as_bytes());
        out.extend_from_slice(b"\",\"coordinates\":");
        match &feature.geometry {
            Geometry::Point(at) => position(out, at),
            Geometry::LineString(line) => array(out, line, position),
            Geometry::Polygon(of) => polygon(out, of),
            Geometry::MultiPolygon(polygons) => array(out, polygons, polygon),
        }
        out.extend_from_slice(b"}}");

        // A position, a ring and a polygon are arrays.
        let (mut positions, mut arrays) = match &feature.geometry {
            Geometry::MultiPolygon(polygons) => (0, polygons.len()),
            _ => (0, 0),
        };
        for line in feature.geometry.lines() {
            arrays += 1 + line.len();
            positions += line.len();
            for at in line {
                self.bounds = join(self.bounds, Some([at.x, at.y, at.x, at.y]));
            }
        }
        if held_by_gdal(arrays, positions, plan.layer.has_z()) > MOST_OF_GDAL {
            self.too_large += 1;
        }
        Ok(())
    }
}

/// What the arrays and the numbers of a geometry take in the memory that GDAL
/// counts for a feature (V432); the rest of a feature is small beside a
/// geometry that comes near the limit.
fn held_by_gdal(arrays: usize, positions: usize, has_z: bool) -> u64 {
    80 * arrays as u64 + 48 * positions as u64 * if has_z { 3 } else { 2 }
}

/// Checks that GDAL reads a number.
fn number(plan: &Plan, id: u64) -> Result<(), Error> {
    if i64::try_from(id).is_err() {
        return Err(plan.failed(format!(
            "a feature has the number {id}, and GDAL reads none above {}",
            i64::MAX
        )));
    }
    Ok(())
}

/// The number of a feature as its member `id`, of which GDAL makes the feature's own.
fn member(out: &mut Vec<u8>, id: u64) {
    out.extend_from_slice(format!("\"id\":{id},").as_bytes());
}

/// The same number as the last of its attributes, where programs show it (D456).
fn attribute(plan: &Plan, out: &mut Vec<u8>, id: u64) {
    if !plan.names.is_empty() {
        out.push(b',');
    }
    out.extend_from_slice(&plan.number);
    out.extend_from_slice(id.to_string().as_bytes());
}

/// The shortest decimal of a finite number, with a point or an exponent.
fn real(out: &mut Vec<u8>, value: f64) {
    serde_json::to_writer(out, &value).expect("a number is JSON, and memory can be written");
}

fn text(out: &mut Vec<u8>, value: &str) {
    serde_json::to_writer(out, value).expect("a text is JSON, and memory can be written");
}

fn array<T>(out: &mut Vec<u8>, all: &[T], one: impl Fn(&mut Vec<u8>, &T)) {
    for (i, value) in all.iter().enumerate() {
        out.push(if i == 0 { b'[' } else { b',' });
        one(out, value);
    }
    if all.is_empty() {
        out.push(b'[');
    }
    out.push(b']');
}

fn position(out: &mut Vec<u8>, at: &Position) {
    out.push(b'[');
    real(out, at.x);
    out.push(b',');
    real(out, at.y);
    if let Some(z) = at.z {
        out.push(b',');
        real(out, z);
    }
    out.push(b']');
}

fn polygon(out: &mut Vec<u8>, of: &Polygon) {
    out.push(b'[');
    array(out, &of.outer, position);
    for hole in &of.holes {
        out.push(b',');
        array(out, hole, position);
    }
    out.push(b']');
}

/// The box of two boxes, `[xmin, ymin, xmax, ymax]`.
fn join(a: Option<[f64; 4]>, b: Option<[f64; 4]>) -> Option<[f64; 4]> {
    match (a, b) {
        (Some(a), Some(b)) => Some([
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]),
        (a, b) => a.or(b),
    }
}

/// What a finished file holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    /// The number of features.
    pub features: u64,
    /// The box of their X and Y; `None` without a feature.
    pub bounds: Option<BoundingBox>,
    /// The bytes of the file. The output holds more after them when features
    /// were [taken back](GeoJsonWriter::take_back).
    pub bytes: u64,
    /// What a reader of the file must know.
    pub warnings: Vec<Warning>,
}

/// A place in a file that is being written, to come back to
/// ([`GeoJsonWriter::take_back`]).
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    at: u64,
    features: u64,
    bounds: Option<[f64; 4]>,
    too_large: u64,
    /// How often something was taken back before.
    taken: u64,
}

/// The numbers that features get as they are written.
#[derive(Clone, Copy)]
enum Ids<'a> {
    /// None but their own.
    Own,
    /// One after the other from this.
    From(u64),
    /// One for each, or none for one that is left out.
    These(&'a [Option<u64>]),
}

/// Writes the features of a file to `W`, a new file or bytes in memory. Numbers
/// are written one by one, so that a caller gives a buffered file
/// (`BufWriter`).
#[derive(Debug)]
pub struct GeoJsonWriter<W> {
    plan: Arc<Plan>,
    out: W,
    written: Mark,
    /// Whether a write failed: the file cannot be finished.
    failed: bool,
}

impl<W: Write + Seek> GeoJsonWriter<W> {
    /// Starts a file at the start of `out`.
    ///
    /// # Errors
    ///
    /// An output that already holds bytes, which a shorter file would leave
    /// after its end: the caller cuts it first. The errors of `out`.
    pub fn create(plan: &GeoJsonPlan, mut out: W) -> Result<Self, Error> {
        let plan = Arc::clone(&plan.0);
        let held = out.seek(SeekFrom::End(0)).map_err(|e| plan.io(e))?;
        if held > 0 {
            return Err(plan.failed(format!(
                "its output already holds {held} bytes, and must be empty"
            )));
        }
        out.write_all(&plan.head).map_err(|e| plan.io(e))?;
        Ok(Self {
            out,
            written: Mark {
                at: plan.head.len() as u64,
                features: 0,
                bounds: None,
                too_large: 0,
                taken: 0,
            },
            plan,
            failed: false,
        })
    }

    /// Writes the next features of the file, as they are.
    ///
    /// # Errors
    ///
    /// Features of another plan, or whose bytes were not given back, which
    /// changes nothing; the errors of the output, after which the file cannot
    /// be finished.
    pub fn write(&mut self, features: &Features) -> Result<(), Error> {
        self.put(features, Ids::Own)
    }

    /// Writes the next features of the file with the numbers `first`, `first` +
    /// 1 and so on.
    ///
    /// # Errors
    ///
    /// Those of [`write`](Self::write); features that have numbers already, or
    /// numbers above 2⁶³ − 1, which change nothing.
    pub fn write_numbered(&mut self, features: &Features, first: u64) -> Result<(), Error> {
        self.put(features, Ids::From(first))
    }

    /// Writes the next features of the file, each with the number that it has here; one
    /// without a number is left out, since a feature that was written stands for it: it
    /// lies in the box of the file already.
    ///
    /// # Errors
    ///
    /// Those of [`write_numbered`](Self::write_numbered); another number of numbers than
    /// of features, which changes nothing either.
    pub fn write_as(&mut self, features: &Features, numbers: &[Option<u64>]) -> Result<(), Error> {
        self.put(features, Ids::These(numbers))
    }

    fn put(&mut self, features: &Features, ids: Ids<'_>) -> Result<(), Error> {
        let plan = Arc::clone(&self.plan);
        if !Arc::ptr_eq(&features.plan, &plan) {
            return Err(plan.failed("the features were encoded for another file".into()));
        }
        if features.bytes.len() != features.length {
            return Err(plan.failed("the bytes of some features were not given back".into()));
        }
        let largest = match ids {
            Ids::Own => None,
            Ids::From(first) => Some(first.saturating_add(features.count.saturating_sub(1))),
            Ids::These(numbers) if numbers.len() as u64 != features.count => {
                return Err(plan.failed(format!(
                    "{} numbers are given for {} features",
                    numbers.len(),
                    features.count
                )));
            }
            Ids::These(numbers) => numbers.iter().copied().max().flatten(),
        };
        if features.count == 0 {
            return Ok(());
        }
        if !matches!(ids, Ids::Own) && features.numbered {
            return Err(plan.failed("some of its features have a number already".into()));
        }
        if let Some(largest) = largest {
            number(&plan, largest)?;
        }
        self.failed = true;
        let (bytes, count) = match ids {
            Ids::Own => {
                // Before the first feature of a file stands no comma.
                let skipped = usize::from(self.written.features == 0);
                let bytes = &features.bytes[skipped..];
                self.out.write_all(bytes).map_err(|e| plan.io(e))?;
                (bytes.len() as u64, features.count)
            }
            Ids::From(first) => self.numbered(&features.bytes, (first..).map(Some))?,
            Ids::These(numbers) => self.numbered(&features.bytes, numbers.iter().copied())?,
        };
        self.failed = false;
        if count > 0 {
            self.written.at += bytes;
            self.written.features += count;
            self.written.bounds = join(self.written.bounds, features.bounds);
            self.written.too_large += features.too_large;
        }
        Ok(())
    }

    /// Writes features with their numbers, but for those without one, and says how many
    /// bytes and features these are. JSON has no line end inside of a text, and the
    /// features none between their parts: a line is a feature, with the comma before the
    /// next.
    fn numbered(
        &mut self,
        bytes: &[u8],
        numbers: impl Iterator<Item = Option<u64>>,
    ) -> Result<(u64, u64), Error> {
        let plan = Arc::clone(&self.plan);
        let (mut written, mut count) = (0, 0);
        let [mut before, mut last] = [Vec::new(), Vec::new()];
        // Before the first line end stands the comma after what was written.
        let lines = bytes.split(|&b| b == b'\n').skip(1);
        for (line, feature) in lines.zip(numbers) {
            let Some(feature) = feature else { continue };
            before.clear();
            member(&mut before, feature);
            last.clear();
            attribute(&plan, &mut last, feature);
            let between = match self.written.features + count {
                0 => &BETWEEN[1..],
                _ => BETWEEN,
            };
            let line = line.strip_suffix(b",").unwrap_or(line);
            let rest = line.strip_prefix(START.as_bytes()).unwrap_or(line);
            let end = rest.windows(GEOMETRY.len()).position(|at| at == GEOMETRY);
            let (values, geometry) = rest.split_at(end.expect("each feature has a geometry"));
            for part in [between, START.as_bytes(), &before, values, &last, geometry] {
                self.out.write_all(part).map_err(|e| plan.io(e))?;
                written += part.len() as u64;
            }
            count += 1;
        }
        Ok((written, count))
    }

    /// Where the file ends now, before what follows the features.
    pub fn mark(&self) -> Mark {
        self.written
    }

    /// Takes the features back that were written since `mark`, a mark of this
    /// writer: the next ones go in their place. Every mark made before is void
    /// then, this one too. The output may be longer than
    /// the file then: after [`finish`](Self::finish) the caller cuts it to
    /// [`Written::bytes`].
    ///
    /// # Errors
    ///
    /// A file one of whose writes failed; a mark that is void or beyond its end; the
    /// errors of the output.
    pub fn take_back(&mut self, mark: &Mark) -> Result<(), Error> {
        self.is_whole()?;
        let taken = self.written.taken;
        if mark.taken != taken {
            return Err(self
                .plan
                .failed("features before the place to come back to were taken back".into()));
        }
        if mark.at > self.written.at {
            return Err(self
                .plan
                .failed("it is not as long as what is taken back of it".into()));
        }
        if mark.at < self.written.at {
            self.failed = true;
            let sought = self.out.seek(SeekFrom::Start(mark.at));
            sought.map_err(|e| self.plan.io(e))?;
            self.failed = false;
        }
        self.written = Mark {
            taken: taken + 1,
            ..*mark
        };
        Ok(())
    }

    fn is_whole(&self) -> Result<(), Error> {
        match self.failed {
            true => Err(self
                .plan
                .failed("some of its features could not be written".into())),
            false => Ok(()),
        }
    }

    /// Ends the file, and gives the output back, flushed. `features` is the
    /// number that the caller meant to write, counted where they were made and
    /// not where they were written.
    ///
    /// # Errors
    ///
    /// A file one of whose writes failed, or that does not hold `features`
    /// features; the errors of the output.
    pub fn finish(mut self, features: u64) -> Result<(W, Written), Error> {
        self.is_whole()?;
        let Mark {
            at,
            features: written,
            bounds,
            too_large,
            taken: _,
        } = self.written;
        if written != features {
            return Err(self.plan.failed(format!(
                "{written} features were written, and {features} were to be"
            )));
        }
        self.out
            .write_all(END)
            .and_then(|()| self.out.flush())
            .map_err(|e| self.plan.io(e))?;
        let warning = Warning {
            location: self.plan.location.clone(),
            kind: WarningKind::LargeFeatures { count: too_large },
        };
        let written = Written {
            features,
            // Finite, as the coordinates were checked to be.
            bounds: bounds
                .and_then(|[xmin, ymin, xmax, ymax]| BoundingBox::new(xmin, ymin, xmax, ymax).ok()),
            bytes: at + END.len() as u64,
            warnings: (too_large > 0).then_some(warning).into_iter().collect(),
        };
        Ok((self.out, written))
    }
}

#[cfg(test)]
mod tests;
