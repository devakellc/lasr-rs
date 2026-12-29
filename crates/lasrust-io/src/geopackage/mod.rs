//! Writing GeoPackage files (5.12, IO-61, IO-72), from the layers and features
//! of [`lasrust_core::vector`], in version 1.2 of the format: an SQLite database
//! with a table for the layer, made without SQLite.
//!
//! A file is written in the steps of a FlatGeobuf file
//! ([`flatgeobuf`](crate::flatgeobuf)): [`GeoPackagePlan::new`],
//! [`GeoPackagePlan::encode`] on any thread, and [`GeoPackageWriter`], which gives
//! features their numbers and can take back those of a chunk that failed.
//!
//! The number of a feature is its key in the table, the FID of GDAL, and no
//! attribute stands beside it. Features without numbers have the keys from 1 on,
//! as GDAL gives them.
//!
//! A table stands in the order of its keys, and the numbers of trees that several
//! chunks have can come in another. So features wait in a scratch file that the
//! caller gives, and [`finish`](GeoPackageWriter::finish) writes the file. It
//! holds [`MEMORY`] bytes at most, however many features there are.
//!
//! The file has no spatial index, which the format leaves to choice.

mod sqlite;

use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::sync::Arc;

use lasrust_core::crs::Crs;
use lasrust_core::grid::BoundingBox;
use lasrust_core::vector::{
    Feature, FieldType, FieldValue, Geometry, GeometryType, Layer, Polygon, Position,
};

use self::sqlite::{MOST_ENTRY, Pages, Stop, Table, Value, row};
use crate::error::Error;
use crate::flatgeobuf::crs::{Held, held};
use crate::geojson::Written;
use crate::location::Location;
use crate::runs::{Record, Sorted, Sorter};
use crate::warning::{Warning, WarningKind};

/// The most memory that [`GeoPackageWriter::finish`] takes, but for some
/// buffers of 64 KiB.
pub const MEMORY: usize = 64 << 20;

/// `GPKG`, and version 1.2 of the format, the first that names itself so. GDAL
/// writes it too.
const APPLICATION: u32 = u32::from_be_bytes(*b"GPKG");
const VERSION: u32 = 10_200;
/// The time of the last change, which every file must have: always this one, so
/// that the same run writes the same bytes.
const CHANGED: &str = "1970-01-01T00:00:00.000Z";
/// The key of a CRS without a code of EPSG, as GDAL gives it, and of none.
const OWN_CRS: i64 = 100_000;
const NO_CRS: i64 = -1;
/// What SQLite allows unless it is built otherwise: the columns of a table, and
/// the bytes of a row and of a statement.
const MOST_COLUMNS: usize = 2_000;
const LARGEST_ROW: usize = 1_000_000_000;
const LONGEST_SQL: usize = 1_000_000;
/// The longest name of a table, which stands with others in entries of indexes.
const LONGEST_NAME: usize = 255;
const _: () = assert!(2 * LONGEST_NAME < MOST_ENTRY);

/// What stands before each encoded feature: its box, its number, or
/// [`NO_NUMBER`], and the bytes of its row.
const BEFORE: usize = 44;
/// The same in the scratch file, without the box.
const HEAD: usize = 12;
const NO_NUMBER: i64 = -1;
/// The bytes that are read and written at once.
const PIECE: usize = 64 << 10;

const SRS: &str = "CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT NOT NULL, \
    srs_id INTEGER NOT NULL PRIMARY KEY, organization TEXT NOT NULL, \
    organization_coordsys_id INTEGER NOT NULL, definition TEXT NOT NULL, description TEXT)";
const CONTENTS: &str = "CREATE TABLE gpkg_contents (table_name TEXT NOT NULL PRIMARY KEY, \
    data_type TEXT NOT NULL, identifier TEXT UNIQUE, description TEXT DEFAULT '', \
    last_change DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')), \
    min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE, srs_id INTEGER, \
    CONSTRAINT fk_gc_r_srs_id FOREIGN KEY (srs_id) REFERENCES gpkg_spatial_ref_sys(srs_id))";
const COLUMNS: &str = "CREATE TABLE gpkg_geometry_columns (table_name TEXT NOT NULL, \
    column_name TEXT NOT NULL, geometry_type_name TEXT NOT NULL, srs_id INTEGER NOT NULL, \
    z TINYINT NOT NULL, m TINYINT NOT NULL, \
    CONSTRAINT pk_geom_cols PRIMARY KEY (table_name, column_name), \
    CONSTRAINT uk_gc_table_name UNIQUE (table_name), \
    CONSTRAINT fk_gc_tn FOREIGN KEY (table_name) REFERENCES gpkg_contents(table_name), \
    CONSTRAINT fk_gc_srs FOREIGN KEY (srs_id) REFERENCES gpkg_spatial_ref_sys (srs_id))";

/// `[xmin, ymin, xmax, ymax]`.
type Bounds = [f64; 4];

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

/// A name in a statement.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[derive(Clone, Debug)]
struct Plan {
    location: Location,
    layer: Layer,
    crs: Option<Held>,
    /// The key of the CRS.
    srs: i64,
    /// The name of the column of the geometries, and the statement of the table.
    geometry: String,
    sql: String,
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

    /// Why SQLite or the format has no such table.
    fn refused(&self) -> Option<String> {
        let name = self.layer.name();
        let fields = self.layer.fields();
        let small = name.to_ascii_lowercase();
        let kept = ["sqlite_", "gpkg_", "rtree_"];
        if name.is_empty() || name.len() > LONGEST_NAME || name.contains('\0') {
            return Some(format!(
                "the name of its layer has {} bytes, and a table of GeoPackage needs one of 1 to \
                 {LONGEST_NAME}, none of them 0",
                name.len()
            ));
        }
        if let Some(kept) = kept.iter().find(|kept| small.starts_with(*kept)) {
            return Some(format!(
                "its layer is named '{name}', and GeoPackage keeps the names that start with \
                 {kept} for itself"
            ));
        }
        // With the key and the geometry.
        if fields.len() + 2 > MOST_COLUMNS {
            return Some(format!(
                "it has {} attributes, and GeoPackage holds {} at most",
                fields.len(),
                MOST_COLUMNS - 2
            ));
        }
        let mut names = std::collections::HashMap::new();
        for field in fields {
            if field.name.contains('\0') {
                return Some("the name of an attribute has a byte 0".into());
            }
            if let Some(other) = names.insert(field.name.to_ascii_lowercase(), &field.name) {
                return Some(format!(
                    "the names of its attributes '{other}' and '{}' differ in small and capital \
                     letters alone, which GeoPackage takes for the same: write .geojson or .fgb",
                    field.name
                ));
            }
        }
        (self.sql.len() > LONGEST_SQL).then(|| {
            format!("the names of its attributes take more than the {LONGEST_SQL} bytes that SQLite reads")
        })
    }

    /// The rows of the table of CRS, in the order of their keys.
    fn systems(&self) -> Vec<(i64, Vec<u8>)> {
        let wgs84 = held(Some(&Crs::from_codes(Some(4326), None)), "GeoPackage").0;
        let wgs84 = wgs84.and_then(|held| held.wkt);
        let system = |name: &str, organization: &str, code: i64, wkt: &str| {
            row(&[
                Value::Text(name),
                Value::Null,
                Value::Text(organization),
                Value::Integer(code),
                Value::Text(wkt),
                Value::Null,
            ])
        };
        const UNDEFINED: &str = "undefined";
        let mut rows = vec![
            (-1, system("Undefined Cartesian SRS", "NONE", -1, UNDEFINED)),
            (0, system("Undefined geographic SRS", "NONE", 0, UNDEFINED)),
        ];
        let wgs84 = wgs84.as_deref().unwrap_or(UNDEFINED);
        rows.push((4326, system("WGS 84 geodetic", "EPSG", 4326, wgs84)));
        if let Some(held) = self.crs.as_ref().filter(|_| self.srs != 4326) {
            let (organization, code) = match held.code {
                Some(code) => ("EPSG", i64::from(code)),
                None => ("NONE", self.srs),
            };
            let name = match (&held.name, held.code) {
                (Some(name), _) => name.clone(),
                (None, Some(code)) => format!("EPSG:{code}"),
                (None, None) => "unnamed".into(),
            };
            let wkt = held.wkt.as_deref().unwrap_or(UNDEFINED);
            rows.push((self.srs, system(&name, organization, code, wkt)));
        }
        rows.sort_by_key(|row| row.0);
        rows
    }

    /// Writes what is not the table of the layer, whose root is `table`.
    fn end<W: Write + Seek>(
        &self,
        mut pages: Pages<W>,
        table: u32,
        bounds: Option<Bounds>,
    ) -> io::Result<(W, u64)> {
        let name = Value::Text(self.layer.name());
        let srs = Value::Integer(self.srs);
        let systems = pages.table(&self.systems())?;
        let [xmin, ymin, xmax, ymax] = match bounds {
            Some(bounds) => bounds.map(Value::Real),
            None => [Value::Null; 4],
        };
        let contents = pages.table(&[(
            1,
            row(&[
                name,
                Value::Text("features"),
                name,
                Value::Text(""),
                Value::Text(CHANGED),
                xmin,
                ymin,
                xmax,
                ymax,
                srs,
            ]),
        )])?;
        // An entry of an index ends with the number of its row.
        let of_name = row(&[name, Value::Integer(1)]);
        let geometry = Value::Text(&self.geometry);
        let kind = self.layer.geometry().name().to_ascii_uppercase();
        let has_z = Value::Integer(i64::from(self.layer.has_z()));
        let columns = pages.table(&[(
            1,
            row(&[
                name,
                geometry,
                Value::Text(&kind),
                srs,
                has_z,
                Value::Integer(0),
            ]),
        )])?;
        let indexes = [
            ("gpkg_contents", 1, pages.index(&of_name)?),
            ("gpkg_contents", 2, pages.index(&of_name)?),
            (
                "gpkg_geometry_columns",
                1,
                pages.index(&row(&[name, geometry, Value::Integer(1)]))?,
            ),
            ("gpkg_geometry_columns", 2, pages.index(&of_name)?),
        ];
        let made = |name: &str, root: u32, sql: &str| {
            let root = Value::Integer(root.into());
            let name = Value::Text(name);
            row(&[Value::Text("table"), name, name, root, Value::Text(sql)])
        };
        let mut own = vec![
            made("gpkg_spatial_ref_sys", systems, SRS),
            made("gpkg_contents", contents, CONTENTS),
            made("gpkg_geometry_columns", columns, COLUMNS),
        ];
        own.extend(indexes.map(|(of, i, root)| {
            row(&[
                Value::Text("index"),
                Value::Text(&format!("sqlite_autoindex_{of}_{i}")),
                Value::Text(of),
                Value::Integer(root.into()),
                Value::Null,
            ])
        }));
        let layer = [made(self.layer.name(), table, &self.sql)];
        pages.end(APPLICATION, VERSION, [&own, &layer])
    }
}

/// Everything about a GeoPackage file that is known before its first feature.
#[derive(Clone, Debug)]
pub struct GeoPackagePlan(Arc<Plan>);

impl GeoPackagePlan {
    /// The file at `location` of a layer.
    ///
    /// # Errors
    ///
    /// A layer whose name or attributes SQLite does not hold: more than 1,998
    /// attributes, or two whose names differ in small and capital letters alone.
    pub fn new(location: &Location, layer: Layer) -> Result<Self, Error> {
        let (crs, lost) = held(layer.crs(), "GeoPackage");
        let srs = match &crs {
            None => NO_CRS,
            Some(held) => match held.code.and_then(|code| i32::try_from(code).ok()) {
                Some(code) if code > 0 => code.into(),
                _ => OWN_CRS,
            },
        };
        let free = |name: &str| {
            let taken = |name: &str| {
                let mut fields = layer.fields().iter();
                fields.any(|field| field.name.eq_ignore_ascii_case(name))
            };
            std::iter::once(name.to_owned())
                .chain((2..).map(|i| format!("{name}_{i}")))
                .find(|name| !taken(name))
                .expect("fewer attributes than names")
        };
        let geometry = free("geom");
        let kind = layer.geometry().name().to_ascii_uppercase();
        let mut sql = format!(
            "CREATE TABLE {} ({} INTEGER PRIMARY KEY NOT NULL, {} {kind}",
            quoted(layer.name()),
            quoted(&free("fid")),
            quoted(&geometry)
        );
        for field in layer.fields() {
            let of = match field.field_type {
                FieldType::Integer => "INTEGER",
                FieldType::Real => "REAL",
                FieldType::Text => "TEXT",
            };
            sql += &format!(", {} {of}", quoted(&field.name));
        }
        sql.push(')');
        let plan = Plan {
            location: location.clone(),
            crs,
            srs,
            geometry,
            sql,
            warnings: lost
                .map(|reason| Warning {
                    location: location.clone(),
                    kind: WarningKind::CrsNotWritten { reason },
                })
                .into_iter()
                .collect(),
            layer,
        };
        match plan.refused() {
            Some(reason) => Err(plan.failed(reason)),
            None => Ok(Self(Arc::new(plan))),
        }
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
    /// A feature that departs from the layer ([`Layer::check`]), or whose row has
    /// more than the 10⁹ bytes that SQLite reads; a number above 2⁶³ − 1.
    pub fn encode(&self, features: &[Feature]) -> Result<Features, Error> {
        let mut encoded = Features {
            plan: Arc::clone(&self.0),
            count: features.len() as u64,
            numbered: 0,
            bounds: None,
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

/// Features encoded by [`GeoPackagePlan::encode`]: the bytes the file will hold.
/// They can be kept elsewhere until those before them are written.
#[derive(Clone, Debug)]
pub struct Features {
    plan: Arc<Plan>,
    count: u64,
    /// Those that have a number of their own.
    numbered: u64,
    bounds: Option<Bounds>,
    /// The number of the bytes, which stays when they are taken out.
    length: usize,
    /// Of each feature what [`BEFORE`] says, and its row.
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
        let mut bounds = None;
        let (mut positions, mut lines) = (0, 0);
        for line in feature.geometry.lines() {
            lines += 1;
            positions += line.len();
            for at in line {
                bounds = join(bounds, Some([at.x, at.y, at.x, at.y]));
            }
        }
        let bounds = bounds.expect("a geometry has a position");
        let texts = feature.values.iter().map(|value| match value {
            FieldValue::Text(text) => text.len(),
            _ => 0,
        });
        let most = 24 * positions
            + 16 * (lines + 8)
            + texts.sum::<usize>()
            + 18 * (feature.values.len() + 1);
        if most > LARGEST_ROW {
            return Err(plan.failed(format!(
                "a feature of {positions} positions has some {} MB, and GeoPackage holds none of \
                 more than 1,000: smaller chunks make smaller features",
                most / 1_000_000
            )));
        }
        let id = match feature.id {
            Some(id) => {
                self.numbered += 1;
                number(&plan, id)?
            }
            None => NO_NUMBER,
        };
        self.bounds = join(self.bounds, Some(bounds));

        let out = &mut self.bytes;
        for value in bounds {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&id.to_le_bytes());
        let size = out.len();
        out.extend_from_slice(&[0; 4]);
        let start = out.len();
        let blob = blob_size(&feature.geometry, plan.layer.has_z());
        let values = || {
            feature.values.iter().map(|value| match value {
                FieldValue::Integer(value) => Value::Integer(*value),
                FieldValue::Real(value) if value.is_finite() => Value::Real(*value),
                FieldValue::Text(value) => Value::Text(value),
                FieldValue::Real(_) | FieldValue::Missing => Value::Null,
            })
        };
        // The key stands in the table, and is null in the row.
        let before = [Value::Null, Value::Blob(blob)];
        sqlite::head(out, before.into_iter().chain(values()));
        let geometry = out.len();
        write_blob(
            out,
            &feature.geometry,
            plan.layer.has_z(),
            plan.srs,
            &bounds,
        );
        debug_assert_eq!(out.len() - geometry, blob);
        values().for_each(|value| value.write(out));
        let bytes = (out.len() - start) as u32;
        out[size..start].copy_from_slice(&bytes.to_le_bytes());
        Ok(())
    }
}

/// The number of a feature as a key.
fn number(plan: &Plan, id: u64) -> Result<i64, Error> {
    i64::try_from(id).map_err(|_| {
        plan.failed(format!(
            "a feature has the number {id}, and GeoPackage holds none above {}",
            i64::MAX
        ))
    })
}

/// The bytes before the geometry itself: with the box, but for a point.
fn before_geometry(of: &Geometry) -> usize {
    match of {
        Geometry::Point(_) => 8,
        _ => 40,
    }
}

fn blob_size(of: &Geometry, has_z: bool) -> usize {
    let position = if has_z { 24 } else { 16 };
    let polygon = |polygon: &Polygon| {
        let rings = std::iter::once(&polygon.outer).chain(&polygon.holes);
        9 + rings.map(|ring| 4 + position * ring.len()).sum::<usize>()
    };
    before_geometry(of)
        + match of {
            Geometry::Point(_) => 5 + position,
            Geometry::LineString(line) => 9 + position * line.len(),
            Geometry::Polygon(of) => polygon(of),
            Geometry::MultiPolygon(of) => 9 + of.iter().map(polygon).sum::<usize>(),
        }
}

/// A geometry as the format holds it: a head, and the WKB of ISO.
fn write_blob(out: &mut Vec<u8>, of: &Geometry, has_z: bool, srs: i64, bounds: &Bounds) {
    let with_box = before_geometry(of) > 8;
    // Version 1, little-endian, and which box follows.
    out.extend_from_slice(&[b'G', b'P', 0, 1 | u8::from(with_box) << 1]);
    out.extend_from_slice(&(srs as i32).to_le_bytes());
    if with_box {
        for i in [0, 2, 1, 3] {
            out.extend_from_slice(&bounds[i].to_le_bytes());
        }
    }
    let start = |out: &mut Vec<u8>, of: GeometryType| {
        let code = match of {
            GeometryType::Point => 1,
            GeometryType::LineString => 2,
            GeometryType::Polygon => 3,
            GeometryType::MultiPolygon => 6,
        };
        out.push(1);
        out.extend_from_slice(&(code + if has_z { 1000u32 } else { 0 }).to_le_bytes());
    };
    let count = |out: &mut Vec<u8>, n: usize| out.extend_from_slice(&(n as u32).to_le_bytes());
    let position = |out: &mut Vec<u8>, at: &Position| {
        for value in [Some(at.x), Some(at.y), at.z].into_iter().flatten() {
            out.extend_from_slice(&value.to_le_bytes());
        }
    };
    let line = |out: &mut Vec<u8>, line: &[Position]| {
        count(out, line.len());
        line.iter().for_each(|at| position(out, at));
    };
    let polygon = |out: &mut Vec<u8>, of: &Polygon| {
        start(out, GeometryType::Polygon);
        count(out, 1 + of.holes.len());
        line(out, &of.outer);
        of.holes.iter().for_each(|hole| line(out, hole));
    };
    match of {
        Geometry::Point(at) => {
            start(out, GeometryType::Point);
            position(out, at);
        }
        Geometry::LineString(of) => {
            start(out, GeometryType::LineString);
            line(out, of);
        }
        Geometry::Polygon(of) => polygon(out, of),
        Geometry::MultiPolygon(of) => {
            start(out, GeometryType::MultiPolygon);
            count(out, of.len());
            of.iter().for_each(|of| polygon(out, of));
        }
    }
}

/// A place in a file that is being written, to come back to
/// ([`GeoPackageWriter::take_back`]).
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    /// The bytes in the scratch file.
    at: u64,
    features: u64,
    /// Whether the features have numbers of their own; nothing says it before the first.
    numbered: Option<bool>,
    /// The key of the last feature, while each is above the one before it.
    last: Option<i64>,
    bounds: Option<Bounds>,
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

/// A row in the scratch file.
struct Row {
    id: i64,
    at: u64,
    length: u32,
}

impl Record for Row {
    const BYTES: usize = 20;
    type Key = (i64, u64);

    fn key(&self) -> Self::Key {
        (self.id, self.at)
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(&self.at.to_le_bytes());
        out.extend_from_slice(&self.length.to_le_bytes());
    }

    fn read(bytes: &[u8]) -> Self {
        Self {
            id: read_id(bytes),
            at: read_id(&bytes[8..]) as u64,
            length: read_u32(&bytes[16..]),
        }
    }
}

fn read_id(bytes: &[u8]) -> i64 {
    i64::from_le_bytes(bytes[..8].try_into().expect("eight bytes"))
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().expect("four bytes"))
}

/// Writes the features of a file to `W`, a new file or bytes in memory. They wait
/// in `S`, a scratch file, which needs about as many bytes as the file.
#[derive(Debug)]
pub struct GeoPackageWriter<W, S> {
    plan: Arc<Plan>,
    out: W,
    scratch: S,
    written: Mark,
    /// Whether a write failed: the file cannot be finished.
    failed: bool,
}

impl<W: Write + Seek, S: Read + Write + Seek> GeoPackageWriter<W, S> {
    /// Starts a file in `out`, whose features wait in `scratch`, both empty.
    /// Nothing is written to `out` before [`finish`](Self::finish).
    ///
    /// # Errors
    ///
    /// An output that already holds bytes; the errors of `out` and `scratch`.
    pub fn create(plan: &GeoPackagePlan, mut out: W, mut scratch: S) -> Result<Self, Error> {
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
                numbered: None,
                last: Some(NO_NUMBER),
                bounds: None,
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
    /// Features of another plan, or whose bytes were not given back, or with
    /// numbers where others have none, which changes nothing; the errors of the
    /// scratch file, after which the file cannot be finished.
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
        let is_own = matches!(ids, Ids::Own);
        if !is_own && features.numbered > 0 {
            return Err(plan.failed("some of its features have a number already".into()));
        }
        if let Some(largest) = largest {
            number(&plan, largest)?;
        }
        let numbered = !is_own || features.numbered > 0;
        let is_mixed = is_own && numbered && features.numbered < features.count;
        if is_mixed
            || self
                .written
                .numbered
                .is_some_and(|before| before != numbered)
        {
            return Err(plan.failed("some of its features have a number, and others none".into()));
        }
        self.failed = true;
        self.written = match ids {
            // Their own, or the next ones.
            Ids::Own if numbered => self.rows(&features.bytes, |_, own| Some(own))?,
            Ids::Own => self.rows(&features.bytes, |before, _| Some(before + 1))?,
            Ids::From(first) => {
                let mut ids = first..;
                self.rows(&features.bytes, |_, _| ids.next().map(|id| id as i64))?
            }
            Ids::These(numbers) => {
                let mut ids = numbers.iter();
                self.rows(&features.bytes, |_, _| {
                    ids.next().copied().flatten().map(|id| id as i64)
                })?
            }
        };
        if self.written.features > 0 {
            self.written.numbered = Some(numbered);
        }
        self.failed = false;
        Ok(())
    }

    /// Writes features with the keys that `key` gives them, but for those that get
    /// none, and says where the file ends then. `key` gets the number of the features
    /// before this one, and its own number.
    fn rows(
        &mut self,
        mut bytes: &[u8],
        mut key: impl FnMut(i64, i64) -> Option<i64>,
    ) -> Result<Mark, Error> {
        let plan = &self.plan;
        let mut waiting = Vec::new();
        let mut written = self.written;
        while !bytes.is_empty() {
            let (head, rest) = bytes.split_at(BEFORE);
            let (row, rest) = rest.split_at(read_u32(&head[BEFORE - 4..]) as usize);
            bytes = rest;
            let Some(id) = key(written.features as i64, read_id(&head[32..])) else {
                continue;
            };
            waiting.extend_from_slice(&id.to_le_bytes());
            waiting.extend_from_slice(&head[BEFORE - 4..]);
            waiting.extend_from_slice(row);
            let bounds = std::array::from_fn(|i| {
                f64::from_le_bytes(head[8 * i..][..8].try_into().expect("eight bytes"))
            });
            written.at += (HEAD + row.len()) as u64;
            written.features += 1;
            written.last = written.last.filter(|last| *last < id).map(|_| id);
            written.bounds = join(written.bounds, Some(bounds));
            if waiting.len() >= PIECE {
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
    /// features; two features with one number; the errors of the output and of the
    /// scratch file.
    pub fn finish(self, features: u64) -> Result<(W, Written), Error> {
        self.finish_within(features, MEMORY)
    }

    /// [`finish`](Self::finish) with another limit of memory, in bytes, which a
    /// few MiB suffice for. The file is the same.
    ///
    /// # Errors
    ///
    /// Those of [`finish`](Self::finish).
    pub fn finish_within(self, features: u64, memory: usize) -> Result<(W, Written), Error> {
        self.finish_asking(features, memory, || Ok(()))
    }

    /// [`finish_within`](Self::finish_within) that asks whether to go on, for each
    /// feature and within a large one, and gives back the error that `ask` answers
    /// with. What the output then holds is no file.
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
        let plan = Arc::clone(&self.plan);
        let written = self.written;
        if written.features != features {
            return Err(plan
                .failed(format!(
                    "{} features were written, and {features} were to be",
                    written.features
                ))
                .into());
        }
        let mut pages = Pages::start(self.out).map_err(|e| plan.io(e))?;
        let mut table = Layout {
            plan: &plan,
            pages: &mut pages,
            table: Table::new(),
            last: None,
        };
        if written.last.is_some() {
            self.scratch.rewind().map_err(|e| plan.scratch(e))?;
            let mut from = BufReader::with_capacity(PIECE, &mut self.scratch);
            for _ in 0..features {
                let mut head = [0; HEAD];
                from.read_exact(&mut head).map_err(|e| plan.scratch(e))?;
                let length = read_u32(&head[8..]);
                table.add(read_id(&head), length, &mut from, &mut ask)?;
            }
        } else {
            let mut sorted = sorted(
                &plan,
                &mut self.scratch,
                written.at,
                features,
                memory / 2,
                &mut ask,
            )?;
            let most = (memory / 2 / size_of::<Row>()).clamp(1, PIECE);
            let mut rows = Vec::new();
            loop {
                while rows.len() < most {
                    let next = sorted.next(&mut self.scratch);
                    match next.map_err(|e| plan.scratch(e))? {
                        Some(row) => rows.push(row),
                        None => break,
                    }
                }
                if rows.is_empty() {
                    break;
                }
                self.scratch.rewind().map_err(|e| plan.scratch(e))?;
                let mut from = BufReader::with_capacity(PIECE, &mut self.scratch);
                let mut at = 0;
                for row in rows.drain(..) {
                    let sought = from.seek_relative(row.at.wrapping_sub(at) as i64);
                    sought.map_err(|e| plan.scratch(e))?;
                    table.add(row.id, row.length, &mut from, &mut ask)?;
                    at = row.at + u64::from(row.length);
                }
            }
        }
        let root = table.table.end(&mut pages).map_err(|e| plan.io(e))?;
        let ended = plan.end(pages, root, written.bounds);
        let (out, bytes) = ended.map_err(|e| plan.io(e))?;
        let written = Written {
            features,
            // Finite, as the coordinates were checked to be.
            bounds: written
                .bounds
                .and_then(|[xmin, ymin, xmax, ymax]| BoundingBox::new(xmin, ymin, xmax, ymax).ok()),
            bytes,
            warnings: Vec::new(),
        };
        Ok((out, written))
    }
}

/// The rows of the scratch file, which ends at `end`, in the order of their keys.
fn sorted<E: From<Error>>(
    plan: &Plan,
    scratch: &mut (impl Read + Write + Seek),
    end: u64,
    features: u64,
    memory: usize,
    ask: &mut impl FnMut() -> Result<(), E>,
) -> Result<Sorted<Row>, E> {
    let failed = |e| plan.scratch(e);
    let mut sorter = Sorter::new(features, memory, end);
    let mut at = 0;
    while at < end {
        if sorter.is_full() {
            sorter.write_run(scratch).map_err(failed)?;
        }
        scratch.seek(SeekFrom::Start(at)).map_err(failed)?;
        let mut from = BufReader::with_capacity(PIECE, &mut *scratch);
        while at < end && !sorter.is_full() {
            ask()?;
            let mut head = [0; HEAD];
            from.read_exact(&mut head).map_err(failed)?;
            let length = read_u32(&head[8..]);
            at += HEAD as u64;
            sorter.push(Row {
                id: read_id(&head),
                at,
                length,
            });
            from.seek_relative(length.into()).map_err(failed)?;
            at += u64::from(length);
        }
    }
    ask()?;
    Ok(sorter.sorted(memory, scratch).map_err(failed)?)
}

/// The table of the layer while it is written.
struct Layout<'a, W> {
    plan: &'a Plan,
    pages: &'a mut Pages<W>,
    table: Table,
    last: Option<i64>,
}

impl<W: Write + Seek> Layout<'_, W> {
    /// Adds the next row, which `from` gives.
    fn add<E: From<Error>>(
        &mut self,
        id: i64,
        length: u32,
        from: &mut impl Read,
        ask: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<(), E> {
        ask()?;
        let plan = self.plan;
        if self.last.replace(id) == Some(id) {
            let reason = format!("two of its features have the number {id}");
            return Err(plan.failed(reason).into());
        }
        let fill = |to: &mut [u8]| from.read_exact(to).map_err(|e| plan.scratch(e).into());
        let added = self.table.add(self.pages, id, length as usize, fill, ask);
        added.map_err(|stop| match stop {
            Stop::Out(error) => plan.io(error).into(),
            Stop::Other(error) => error,
        })
    }
}
