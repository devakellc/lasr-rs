//! Writing FlatGeobuf files (5.12, IO-61, IO-70), from the layers and features
//! of [`lasr_core::vector`], in version 3 of the format.
//!
//! A file is written in the steps of a GeoJSON file ([`geojson`](crate::geojson)):
//!
//! 1. [`FlatGeobufPlan::new`] checks the layer, and says what is lost of the CRS.
//! 2. [`FlatGeobufPlan::encode`] checks features and turns them into the bytes
//!    the file will hold, on any thread.
//! 3. [`FlatGeobufWriter`] takes them in their order. It can give features their
//!    numbers, which are known only then (ST-30), and take back those of a
//!    chunk that failed (D212).
//!
//! The index of a file stands before its features, which stand in the order of
//! the index. So features wait in a scratch file that the caller gives, and
//! [`finish`](FlatGeobufWriter::finish) writes the file. It holds
//! [`MEMORY`] bytes at most, however many features there are.
//!
//! The features of a FlatGeobuf file have no numbers but their places, which are those of
//! the index. A number of a feature is therefore the value of an attribute,
//! the last one, which is there when a feature has a number, or when the plan
//! [says](FlatGeobufPlan::with_numbers) that they get some.

mod buffer;
mod crs;
mod index;

use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::sync::Arc;

use lasr_core::grid::BoundingBox;
use lasr_core::vector::{Feature, FieldType, FieldValue, Geometry, GeometryType, Layer, Polygon};

use self::buffer::{ALIGNED, Buffer, ROOT, Slot};
use self::index::{Bounds, Item, Sorted, Sorter, Tree, hilbert, read_bounds};
use crate::error::Error;
use crate::geojson::Written;
use crate::location::Location;
use crate::warning::{Warning, WarningKind};

/// The most memory that [`FlatGeobufWriter::finish`] takes, but for some
/// buffers of 64 KiB.
pub const MEMORY: usize = 64 << 20;

/// `fgb`, the version of the format, `fgb` and that of its schema.
const MAGIC: [u8; 8] = *b"fgb\x03fgb\x01";
/// The most bytes of the header, and of a feature, that the Rust library of the
/// format reads (V462). GDAL has no such limits.
const MOST_READ: usize = 10 << 20;
/// The most bytes of a feature: a FlatBuffer has at most 2 GiB.
const LARGEST_FEATURE: usize = (2 << 30) - (1 << 20);
/// What stands before each feature that waits: its box, and where the length of
/// its attributes is.
const BEFORE: usize = 36;
/// The number of a feature among its attributes: the place of the attribute and
/// its value.
const NUMBER: u32 = 10;
/// The most bytes between two features that are read along with them.
const GAP: u64 = 4 << 10;

fn geometry_type(of: GeometryType) -> u8 {
    match of {
        GeometryType::Point => 1,
        GeometryType::LineString => 2,
        GeometryType::Polygon => 3,
        GeometryType::MultiPolygon => 6,
    }
}

fn field_type(of: FieldType) -> u8 {
    match of {
        FieldType::Integer => 7,
        FieldType::Real => 10,
        FieldType::Text => 11,
    }
}

#[derive(Clone, Debug)]
struct Plan {
    location: Location,
    layer: Layer,
    crs: Option<crs::Held>,
    /// The name of the attribute that holds the numbers of the features.
    number: String,
    /// Whether that attribute is there without a feature that has a number.
    numbered: bool,
    warnings: Vec<Warning>,
}

impl Plan {
    fn failed(&self, reason: String) -> Error {
        Error::VectorNotWritten {
            location: self.location.to_string(),
            reason,
        }
    }

    fn io(&self, error: io::Error) -> Error {
        Error::Output {
            location: self.location.to_string(),
            error,
        }
    }

    fn scratch(&self, error: io::Error) -> Error {
        self.io(io::Error::new(
            error.kind(),
            format!("its scratch file: {error}"),
        ))
    }

    /// Checks that the format holds a feature with so many positions and lines,
    /// bytes of text, and attributes.
    fn holds(
        &self,
        positions: usize,
        lines: usize,
        texts: usize,
        values: usize,
    ) -> Result<(), Error> {
        // A table with its vtable, its vectors and what fills them up is below
        // 128 bytes.
        let most = 24 * positions + 128 * (lines + 2) + texts + 10 * (values + 1);
        if most > LARGEST_FEATURE {
            return Err(self.failed(format!(
                "a feature of {positions} positions has some {} MiB, and FlatGeobuf holds none of \
                 2 GiB or more: smaller chunks make smaller features",
                most >> 20
            )));
        }
        Ok(())
    }

    /// What stands before the index.
    fn header(&self, features: u64, bounds: Option<Bounds>, numbered: bool) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        let mut to = Buffer::start(&mut out);
        let layer = &self.layer;
        let columns = layer.fields().len() + usize::from(numbered);
        let node = if features > 0 { index::NODE as u16 } else { 0 };
        let [name, envelope, _, _, _, _, _, all, _, _, crs] = to.table(
            ROOT,
            [
                Slot::Offset,
                Slot::offset_if(bounds.is_some()),
                Slot::Byte(geometry_type(layer.geometry())),
                Slot::Byte(u8::from(layer.has_z())),
                Slot::Absent,
                Slot::Absent,
                Slot::Absent,
                Slot::offset_if(columns > 0),
                Slot::Long(features),
                Slot::Short(node),
                Slot::offset_if(self.crs.is_some()),
            ],
        );
        to.text(name, layer.name());
        if let Some(bounds) = bounds {
            to.reals(envelope, 4, bounds.into_iter());
        }
        if columns > 0 {
            let fields = layer
                .fields()
                .iter()
                .map(|field| (field.name.as_str(), field.field_type));
            let number = numbered.then_some((self.number.as_str(), FieldType::Integer));
            let places = to.offsets(all, columns);
            for (place, (name, of)) in places.zip(fields.chain(number)) {
                let [at, _] = to.table(place, [Slot::Offset, Slot::Byte(field_type(of))]);
                to.text(at, name);
            }
        }
        if let Some(held) = &self.crs {
            let texts = [&held.name, &held.wkt];
            let [there_name, there_wkt] = texts.map(|text| Slot::offset_if(text.is_some()));
            let [org, _, name, _, wkt] = to.table(
                crs,
                [
                    Slot::offset_if(held.code.is_some()),
                    held.code.map_or(Slot::Absent, Slot::Int),
                    there_name,
                    Slot::Absent,
                    there_wkt,
                ],
            );
            if held.code.is_some() {
                to.text(org, "EPSG");
            }
            for (at, text) in [name, wkt].into_iter().zip(texts) {
                if let Some(text) = text {
                    to.text(at, text);
                }
            }
        }
        to.end();
        out
    }
}

/// Everything about a FlatGeobuf file that is known before its first feature.
#[derive(Clone, Debug)]
pub struct FlatGeobufPlan(Arc<Plan>);

impl FlatGeobufPlan {
    /// The file at `location` of a layer.
    ///
    /// # Errors
    ///
    /// More than 65,535 attributes, or a layer whose names take more than the
    /// 10 MiB that readers allow.
    pub fn new(location: &Location, layer: Layer) -> Result<Self, Error> {
        let (crs, lost) = crs::held(layer.crs());
        let taken = |name: &str| {
            let mut fields = layer.fields().iter();
            fields.any(|field| field.name.to_lowercase() == name)
        };
        let number = std::iter::once("id".to_owned())
            .chain((2..).map(|i| format!("id_{i}")))
            .find(|name| !taken(name))
            .expect("fewer attributes than names");
        let plan = Plan {
            location: location.clone(),
            crs,
            number,
            numbered: false,
            warnings: lost
                .map(|reason| Warning {
                    location: location.clone(),
                    kind: WarningKind::CrsNotWritten { reason },
                })
                .into_iter()
                .collect(),
            layer,
        };
        let fields = plan.layer.fields();
        // With the one of the numbers.
        if fields.len() > usize::from(u16::MAX) {
            return Err(plan.failed(format!(
                "it has {} attributes, and FlatGeobuf holds 65,536 with the number of the feature",
                fields.len()
            )));
        }
        let names: usize = fields.iter().map(|field| field.name.len()).sum();
        let texts = names + plan.layer.name().len();
        if texts > MOST_READ || plan.header(1, Some([0.0; 4]), true).len() > MOST_READ {
            return Err(plan.failed(format!(
                "the names of its layer and its {} attributes take more than the 10 MiB that \
                 readers of FlatGeobuf allow",
                fields.len()
            )));
        }
        Ok(Self(Arc::new(plan)))
    }

    /// The same file, whose features get numbers: it has the attribute for them
    /// also when it gets no feature, like the other files of its layer.
    #[must_use]
    pub fn with_numbers(self) -> Self {
        let mut plan = Arc::unwrap_or_clone(self.0);
        plan.numbered = true;
        Self(Arc::new(plan))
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
    /// A feature that departs from the layer ([`Layer::check`]), or that has
    /// more than 2 GiB; a number above 2⁶³ − 1, as in a GeoJSON file.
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

/// Features encoded by [`FlatGeobufPlan::encode`]: the bytes the file will hold,
/// but for the numbers that the writer gives. They can be kept elsewhere until
/// those before them are written.
#[derive(Clone, Debug)]
pub struct Features {
    plan: Arc<Plan>,
    count: u64,
    /// Whether one has a number of its own.
    numbered: bool,
    bounds: Option<Bounds>,
    /// Those that take more than [`MOST_READ`] bytes.
    too_large: u64,
    /// The number of the bytes, which stays when they are taken out.
    length: usize,
    /// Of each feature its box, where the length of its attributes stands after
    /// its start, and what the file holds of it: its size, and a FlatBuffer that
    /// ends with its attributes and the zeros after them.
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
        let has_z = plan.layer.has_z();
        let mut bounds = None;
        let (mut positions, mut lines) = (0, 0);
        for line in feature.geometry.lines() {
            lines += 1;
            positions += line.len();
            for at in line {
                bounds = join(bounds, Some([at.x, at.y, at.x, at.y]));
            }
        }
        let texts = feature.values.iter().map(|value| match value {
            FieldValue::Text(text) => text.len(),
            _ => 0,
        });
        plan.holds(positions, lines, texts.sum(), feature.values.len())?;
        let bounds = bounds.expect("a geometry has a position");
        self.bounds = join(self.bounds, Some(bounds));

        for value in bounds {
            self.bytes.extend_from_slice(&value.to_le_bytes());
        }
        let place = self.bytes.len();
        self.bytes.extend_from_slice(&[0; 4]);
        let mut to = Buffer::start(&mut self.bytes);
        let [geometry, attributes] = to.table(ROOT, [Slot::Offset; 2]);
        self::geometry(&mut to, geometry, &feature.geometry, has_z);
        to.vector(attributes, 0, 1);
        let length = to.at() - 4;
        let first = to.at();
        for (i, value) in feature.values.iter().enumerate() {
            let head = |out: &mut Vec<u8>| out.extend_from_slice(&(i as u16).to_le_bytes());
            match value {
                FieldValue::Integer(value) => {
                    head(to.out);
                    to.out.extend_from_slice(&value.to_le_bytes());
                }
                FieldValue::Real(value) if value.is_finite() => {
                    head(to.out);
                    to.out.extend_from_slice(&value.to_le_bytes());
                }
                FieldValue::Text(value) => {
                    head(to.out);
                    to.out
                        .extend_from_slice(&(value.len() as u32).to_le_bytes());
                    to.out.extend_from_slice(value.as_bytes());
                }
                // One that is not there is null.
                FieldValue::Real(_) | FieldValue::Missing => {}
            }
        }
        if let Some(id) = feature.id {
            self.numbered = true;
            to.out.extend_from_slice(&number(&plan, id)?);
        }
        let count = (to.at() - first) as u32;
        to.end();
        let start = place + 4;
        self.too_large += u64::from(self.bytes.len() - start > MOST_READ);
        self.bytes[start + length..][..4].copy_from_slice(&count.to_le_bytes());
        self.bytes[place..start].copy_from_slice(&(length as u32).to_le_bytes());
        Ok(())
    }
}

/// The number of a feature as an attribute.
fn number(plan: &Plan, id: u64) -> Result<[u8; NUMBER as usize], Error> {
    let id = i64::try_from(id).map_err(|_| {
        plan.failed(format!(
            "a feature has the number {id}, and GDAL reads none above {}",
            i64::MAX
        ))
    })?;
    let mut bytes = [0; NUMBER as usize];
    // Checked when the plan was made.
    bytes[..2].copy_from_slice(&(plan.layer.fields().len() as u16).to_le_bytes());
    bytes[2..].copy_from_slice(&id.to_le_bytes());
    Ok(bytes)
}

fn geometry(to: &mut Buffer<'_>, from: usize, of: &Geometry, has_z: bool) {
    match of {
        Geometry::MultiPolygon(polygons) => {
            let [.., parts] = to.table(
                from,
                [
                    Slot::Absent,
                    Slot::Absent,
                    Slot::Absent,
                    Slot::Absent,
                    Slot::Absent,
                    Slot::Absent,
                    Slot::Byte(geometry_type(GeometryType::MultiPolygon)),
                    Slot::Offset,
                ],
            );
            let places = to.offsets(parts, polygons.len());
            for (place, polygon) in places.zip(polygons) {
                polygon_table(to, place, polygon, has_z);
            }
        }
        Geometry::Polygon(polygon) => polygon_table(to, from, polygon, has_z),
        Geometry::Point(_) | Geometry::LineString(_) => {
            let line = of.lines().next().expect("a point or a line");
            coordinates(to, from, &[line], of.geometry_type(), has_z);
        }
    }
}

fn polygon_table(to: &mut Buffer<'_>, from: usize, of: &Polygon, has_z: bool) {
    let rings: Vec<_> = std::iter::once(&of.outer[..])
        .chain(of.holes.iter().map(|hole| &hole[..]))
        .collect();
    coordinates(to, from, &rings, GeometryType::Polygon, has_z);
}

/// The table of lines, one after the other, with the end of each when there is
/// more than one.
fn coordinates(
    to: &mut Buffer<'_>,
    from: usize,
    lines: &[&[lasr_core::vector::Position]],
    of: GeometryType,
    has_z: bool,
) {
    let [ends, xy, z, ..] = to.table(
        from,
        [
            Slot::offset_if(lines.len() > 1),
            Slot::Offset,
            Slot::offset_if(has_z),
            Slot::Absent,
            Slot::Absent,
            Slot::Absent,
            Slot::Byte(geometry_type(of)),
        ],
    );
    if lines.len() > 1 {
        to.vector(ends, lines.len(), 4);
        let mut end = 0;
        for line in lines {
            end += line.len() as u32;
            to.out.extend_from_slice(&end.to_le_bytes());
        }
    }
    let count: usize = lines.iter().map(|line| line.len()).sum();
    let all = || lines.iter().copied().flatten();
    to.reals(xy, 2 * count, all().flat_map(|at| [at.x, at.y]));
    if has_z {
        to.reals(z, count, all().map(|at| at.z.unwrap_or(0.0)));
    }
}

/// The box of two boxes.
fn join(a: Option<Bounds>, b: Option<Bounds>) -> Option<Bounds> {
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

/// A place in a file that is being written, to come back to
/// ([`FlatGeobufWriter::take_back`]).
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    /// The bytes in the scratch file.
    at: u64,
    features: u64,
    numbered: bool,
    bounds: Option<Bounds>,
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

/// Writes the features of a file to `W`, a new file or bytes in memory. They wait
/// in `S`, a scratch file, which needs as many bytes as the file, and up to a
/// third more for points. Neither needs a buffer.
#[derive(Debug)]
pub struct FlatGeobufWriter<W, S> {
    plan: Arc<Plan>,
    out: W,
    scratch: S,
    written: Mark,
    /// Whether a write failed: the file cannot be finished.
    failed: bool,
}

impl<W: Write + Seek, S: Read + Write + Seek> FlatGeobufWriter<W, S> {
    /// Starts a file in `out`, whose features wait in `scratch`, both empty.
    /// Nothing is written to `out` before [`finish`](Self::finish).
    ///
    /// # Errors
    ///
    /// An output that already holds bytes, which a shorter file would leave
    /// after its end: the caller cuts it first. The errors of `out` and
    /// `scratch`.
    pub fn create(plan: &FlatGeobufPlan, mut out: W, mut scratch: S) -> Result<Self, Error> {
        let plan = Arc::clone(&plan.0);
        let held = out.seek(SeekFrom::End(0)).map_err(|e| plan.io(e))?;
        if held > 0 {
            return Err(plan.failed(format!(
                "its output already holds {held} bytes, and must be empty"
            )));
        }
        scratch.rewind().map_err(|e| plan.scratch(e))?;
        Ok(Self {
            out,
            scratch,
            written: Mark {
                at: 0,
                features: 0,
                numbered: plan.numbered,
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
    /// changes nothing; the errors of the scratch file, after which the file
    /// cannot be finished.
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
    /// without a number is left out, since a feature that was written stands for it.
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
        let written = match ids {
            Ids::Own => {
                let written = self.scratch.write_all(&features.bytes);
                written.map_err(|e| plan.scratch(e))?;
                Mark {
                    at: self.written.at + features.bytes.len() as u64,
                    features: self.written.features + features.count,
                    numbered: self.written.numbered || features.numbered,
                    bounds: join(self.written.bounds, features.bounds),
                    too_large: self.written.too_large + features.too_large,
                    ..self.written
                }
            }
            Ids::From(first) => self.numbered(&features.bytes, (first..).map(Some))?,
            Ids::These(numbers) => self.numbered(&features.bytes, numbers.iter().copied())?,
        };
        self.failed = false;
        self.written = written;
        Ok(())
    }

    /// Writes features with their numbers, but for those without one, and says where the
    /// file ends then: a feature ends with its attributes, so that one more goes after
    /// them, in the place of the zeros.
    fn numbered(
        &mut self,
        mut bytes: &[u8],
        mut numbers: impl Iterator<Item = Option<u64>>,
    ) -> Result<Mark, Error> {
        const ROOM: usize = 64 << 10;
        let plan = Arc::clone(&self.plan);
        let mut waiting = Vec::new();
        let mut written = self.written;
        while !bytes.is_empty() {
            let (head, rest) = bytes.split_at(BEFORE);
            let length = read_u32(&head[BEFORE - 4..]) as usize;
            let size = read_u32(rest) as usize + 4;
            let (feature, rest) = rest.split_at(size);
            bytes = rest;
            let Some(id) = numbers.next().flatten() else {
                continue;
            };
            let start = waiting.len() + BEFORE;
            let attributes = read_u32(&feature[length..]);
            waiting.extend_from_slice(head);
            waiting.extend_from_slice(&feature[..length + 4 + attributes as usize]);
            waiting.extend_from_slice(&number(&plan, id)?);
            let size = (waiting.len() - start).next_multiple_of(ALIGNED);
            waiting.resize(start + size, 0);
            for (at, value) in [(0, size as u32 - 4), (length, attributes + NUMBER)] {
                waiting[start + at..][..4].copy_from_slice(&value.to_le_bytes());
            }
            written.at += (BEFORE + size) as u64;
            written.features += 1;
            written.numbered = true;
            written.bounds = join(written.bounds, Some(read_bounds(head)));
            written.too_large += u64::from(size > MOST_READ);
            if waiting.len() >= ROOM {
                let full = self.scratch.write_all(&waiting);
                full.map_err(|e| plan.scratch(e))?;
                waiting.clear();
            }
        }
        let rest = self.scratch.write_all(&waiting);
        rest.map_err(|e| plan.scratch(e))?;
        Ok(written)
    }

    /// Where the features end now.
    pub fn mark(&self) -> Mark {
        self.written
    }

    /// Takes the features back that were written since `mark`, a mark of this
    /// writer: the next ones go in their place. Every mark made before is void
    /// then, this one too.
    ///
    /// # Errors
    ///
    /// A file one of whose writes failed; a mark that is void or beyond its end; the
    /// errors of the scratch file.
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
            let sought = self.scratch.seek(SeekFrom::Start(mark.at));
            sought.map_err(|e| self.plan.scratch(e))?;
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

    /// Writes the file, and gives the output back, flushed. `features` is the
    /// number that the caller meant to write, counted where they were made and
    /// not where they were written. Takes [`MEMORY`] bytes at most.
    ///
    /// # Errors
    ///
    /// A file one of whose writes failed, or that does not hold `features`
    /// features; the errors of the output and of the scratch file.
    pub fn finish(self, features: u64) -> Result<(W, Written), Error> {
        self.finish_within(features, MEMORY)
    }

    /// [`finish`](Self::finish) with another limit of memory, in bytes, which a
    /// few MiB suffice for: less makes more runs of features to sort, and more
    /// reads. The file is the same.
    ///
    /// # Errors
    ///
    /// Those of [`finish`](Self::finish).
    pub fn finish_within(self, features: u64, memory: usize) -> Result<(W, Written), Error> {
        self.finish_asking(features, memory, || Ok(()))
    }

    /// [`finish_within`](Self::finish_within) that asks whether to go on, before
    /// it moves the next `memory` bytes at the latest, and gives back the error
    /// that `ask` answers with. What the output then holds is no file.
    ///
    /// # Errors
    ///
    /// Those of [`finish`](Self::finish), and of `ask`.
    pub fn finish_asking<E: From<Error>>(
        mut self,
        features: u64,
        memory: usize,
        mut ask: impl FnMut() -> Result<(), E>,
    ) -> Result<(W, Written), E> {
        self.is_whole()?;
        let Mark {
            at: end,
            features: written,
            numbered,
            bounds,
            too_large,
            taken: _,
        } = self.written;
        if written != features {
            return Err(self
                .plan
                .failed(format!(
                    "{written} features were written, and {features} were to be"
                ))
                .into());
        }
        let plan = Arc::clone(&self.plan);
        let header = plan.header(features, bounds, numbered);
        self.out
            .rewind()
            .and_then(|()| self.out.write_all(&header))
            .map_err(|e| plan.io(e))?;
        let mut at = header.len() as u64;
        drop(header);
        if let Some(extent) = &bounds {
            let sorted = self.sorted(features, extent, end, memory / 2, &mut ask)?;
            let start = at + index::size(features);
            at = self.copy(sorted, Tree::new(features, at), start, memory / 2, &mut ask)?;
        }
        self.out
            .seek(SeekFrom::Start(at))
            .and_then(|_| self.out.flush())
            .map_err(|e| plan.io(e))?;
        let warning = Warning {
            location: plan.location.clone(),
            kind: WarningKind::FeaturesAboveTenMiB { count: too_large },
        };
        let written = Written {
            features,
            // Finite, as the coordinates were checked to be.
            bounds: bounds
                .and_then(|[xmin, ymin, xmax, ymax]| BoundingBox::new(xmin, ymin, xmax, ymax).ok()),
            bytes: at,
            warnings: (too_large > 0).then_some(warning).into_iter().collect(),
        };
        Ok((self.out, written))
    }

    /// The features of the scratch file in the order of the index.
    fn sorted<E: From<Error>>(
        &mut self,
        features: u64,
        extent: &Bounds,
        end: u64,
        memory: usize,
        ask: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Sorted, E> {
        let plan = Arc::clone(&self.plan);
        let failed = |e| plan.scratch(e);
        let mut sorter = Sorter::new(features, memory, end);
        let mut at = 0;
        while at < end {
            if sorter.is_full() {
                sorter.write_run(&mut self.scratch).map_err(failed)?;
            }
            self.scratch.seek(SeekFrom::Start(at)).map_err(failed)?;
            let mut from = BufReader::with_capacity(64 << 10, &mut self.scratch);
            while at < end && !sorter.is_full() {
                ask()?;
                let mut head = [0; BEFORE + 4];
                from.read_exact(&mut head).map_err(failed)?;
                let bounds = read_bounds(&head);
                let size = read_u32(&head[BEFORE..]);
                sorter.push(Item {
                    hilbert: hilbert(&bounds, extent),
                    bounds,
                    at: at + BEFORE as u64,
                    length: size + 4,
                });
                from.seek_relative(i64::from(size)).map_err(failed)?;
                at += BEFORE as u64 + 4 + u64::from(size);
            }
        }
        ask()?;
        Ok(sorter.sorted(memory, &mut self.scratch).map_err(failed)?)
    }

    /// Writes the index, and the features from `start` of the file on. Returns
    /// where they end.
    fn copy<E: From<Error>>(
        &mut self,
        mut sorted: Sorted,
        mut tree: Tree,
        start: u64,
        memory: usize,
        ask: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<u64, E> {
        let plan = Arc::clone(&self.plan);
        let mut batch = Batch::new(memory);
        let (mut at, mut offset) = (start, 0);
        loop {
            let item = sorted.next(&mut self.scratch);
            let Some(item) = item.map_err(|e| plan.scratch(e))? else {
                break;
            };
            let added = tree.add(&item.bounds, offset, &mut self.out);
            added.map_err(|e| plan.io(e))?;
            offset += u64::from(item.length);
            if !batch.has_room(item.length) {
                at = self.write_batch(&mut batch, at, ask)?;
            }
            if !batch.has_room(item.length) {
                at = self.write_large(&mut batch.bytes, &item, at, ask)?;
                continue;
            }
            batch.pieces.push(Piece {
                from: item.at,
                to: batch.filled,
                length: item.length as usize,
            });
            batch.filled += item.length as usize;
        }
        let at = self.write_batch(&mut batch, at, ask)?;
        tree.end(&mut self.out).map_err(|e| plan.io(e))?;
        Ok(at)
    }

    /// Reads the features of a batch in the order in which they stand in the
    /// scratch file, and writes them at `at` in that of the index.
    fn write_batch<E: From<Error>>(
        &mut self,
        batch: &mut Batch,
        at: u64,
        ask: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<u64, E> {
        let plan = &self.plan;
        batch.pieces.sort_unstable_by_key(|piece| piece.from);
        let mut near = Vec::new();
        let mut rest = &batch.pieces[..];
        while let Some(first) = rest.first() {
            ask()?;
            // Those that lie close together are read at once.
            let mut end = first.from + first.length as u64;
            let more = rest[1..].iter().take_while(|next| {
                let after = next.from + next.length as u64;
                let is_near = next.from - end <= GAP && after - first.from <= 64 << 10;
                if is_near {
                    end = after;
                }
                is_near
            });
            let (together, others) = rest.split_at(1 + more.count());
            rest = others;
            let sought = self.scratch.seek(SeekFrom::Start(first.from));
            sought.map_err(|e| plan.scratch(e))?;
            if let [one] = together {
                let to = &mut batch.bytes[one.to..][..one.length];
                self.scratch.read_exact(to).map_err(|e| plan.scratch(e))?;
                continue;
            }
            near.resize((end - first.from) as usize, 0);
            let read = self.scratch.read_exact(&mut near);
            read.map_err(|e| plan.scratch(e))?;
            for piece in together {
                let from = &near[(piece.from - first.from) as usize..][..piece.length];
                batch.bytes[piece.to..][..piece.length].copy_from_slice(from);
            }
        }
        self.out
            .seek(SeekFrom::Start(at))
            .and_then(|_| self.out.write_all(&batch.bytes[..batch.filled]))
            .map_err(|e| plan.io(e))?;
        let at = at + batch.filled as u64;
        batch.pieces.clear();
        batch.filled = 0;
        Ok(at)
    }

    /// Copies a feature that is larger than `room` in parts.
    fn write_large<E: From<Error>>(
        &mut self,
        room: &mut [u8],
        item: &Item,
        at: u64,
        ask: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<u64, E> {
        let plan = &self.plan;
        let sought = self.scratch.seek(SeekFrom::Start(item.at));
        sought.map_err(|e| plan.scratch(e))?;
        let sought = self.out.seek(SeekFrom::Start(at));
        sought.map_err(|e| plan.io(e))?;
        let mut left = item.length as usize;
        while left > 0 {
            ask()?;
            let part = left.min(room.len());
            let read = self.scratch.read_exact(&mut room[..part]);
            read.map_err(|e| plan.scratch(e))?;
            let written = self.out.write_all(&room[..part]);
            written.map_err(|e| plan.io(e))?;
            left -= part;
        }
        Ok(at + u64::from(item.length))
    }
}

/// Features that are copied together.
struct Batch {
    bytes: Vec<u8>,
    pieces: Vec<Piece>,
    /// The bytes that the features take.
    filled: usize,
}

/// A feature of a batch: where it is in the scratch file and in the batch.
struct Piece {
    from: u64,
    to: usize,
    length: usize,
}

impl Batch {
    fn new(memory: usize) -> Self {
        Self {
            // A feature takes some 100 bytes and more.
            bytes: vec![0; (memory / 4 * 3).max(1)],
            pieces: Vec::with_capacity((memory / 4 / size_of::<Piece>()).max(1)),
            filled: 0,
        }
    }

    fn has_room(&self, length: u32) -> bool {
        self.pieces.len() < self.pieces.capacity()
            && self.bytes.len() - self.filled >= length as usize
    }
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().expect("four bytes"))
}

#[cfg(test)]
mod tests;
