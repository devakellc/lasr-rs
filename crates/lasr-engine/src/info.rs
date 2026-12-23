//! What `lasr info` prints (CL-4): the headers of the sources and what their
//! catalog says of them together.
//!
//! It is here (D100) because the command line depends on this crate alone (AR-1) and because
//! JSON is written here and in lasr-io only (QR-12).
//!
//! Everything comes from the catalog ([`Catalog`], IO-43 to IO-47), which is
//! built with the records of its files ([`Catalog::build_with_records`]) and
//! opens each file once: what is told of a source is told of one file, though
//! another may take its place meanwhile, and a remote one costs its requests
//! once. No point is read.

use std::fmt;

use lasr_core::attribute::Scaling;
use lasr_core::crs::Crs;
use lasr_io::{ByteSources, Catalog, CatalogSource, Error, Location, Warning};
use serde_json::{Value, json};

use crate::printable;
use crate::printable::printable_json;

/// The headers of the sources of a catalog, and the catalog (CL-4).
/// [`to_json`](Self::to_json) gives them as JSON, `Display` as text.
#[derive(Clone, Debug)]
pub struct Info {
    sources: Vec<SourceInfo>,
    /// `None` when an EPT dataset does not say.
    point_count: Option<u64>,
    bounds: [f64; 6],
    crs: CrsText,
    warnings: Vec<Warning>,
}

/// One source, as CL-4 lists it.
#[derive(Clone, Debug)]
struct SourceInfo {
    /// Without query string or credentials (IO-4).
    location: String,
    kind: &'static str,
    /// `None` for an EPT dataset.
    version: Option<String>,
    point_format: u8,
    point_count: Option<u64>,
    /// `xmin, ymin, zmin, xmax, ymax, zmax`, as declared.
    bounds: [f64; 6],
    scale: [f64; 3],
    offset: [f64; 3],
    crs: CrsText,
    index: &'static str,
    records: Vec<RecordText>,
}

/// A CRS in the form of CL-4.
#[derive(Clone, Debug, Default)]
struct CrsText {
    wkt: String,
    horizontal: Option<u32>,
    vertical: Option<u32>,
    /// The name and the factor to metres.
    linear_unit: Option<(String, f64)>,
}

/// A record in the form of CL-4.
#[derive(Clone, Debug)]
struct RecordText {
    user_id: String,
    record_id: u16,
    description: String,
    length: u64,
}

impl Info {
    /// Builds the catalog of the inputs, with the header and the records of
    /// each of its sources.
    ///
    /// # Errors
    ///
    /// Those of [`Catalog::build_with_records`] and [`Catalog::fill_all`]: the
    /// first source that cannot be read ends it, which D104 changes in the
    /// second half of P1-11.
    pub fn read(inputs: &[Location], sources: &ByteSources) -> Result<Self, Error> {
        let catalog = Catalog::build_with_records(inputs, sources)?;
        catalog.fill_all(sources)?;
        let infos: Vec<SourceInfo> = catalog.sources().iter().map(SourceInfo::of).collect();
        let mut warnings = catalog.warnings();
        warnings.extend(catalog.totals());
        let horizontal = catalog.bounds();
        // `f64::min` and `max` pass over an edge that is not a number.
        let z = |edge: usize, pick: fn(f64, f64) -> f64| {
            infos.iter().map(|i| i.bounds[edge]).fold(f64::NAN, pick)
        };
        Ok(Self {
            point_count: catalog.point_count(),
            bounds: [
                horizontal.xmin(),
                horizontal.ymin(),
                z(2, f64::min),
                horizontal.xmax(),
                horizontal.ymax(),
                z(5, f64::max),
            ],
            crs: CrsText::of(catalog.crs()),
            sources: infos,
            warnings,
        })
    }

    /// What was tolerated in the sources, in the order it was found, then what
    /// is counted over all of them.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// The JSON object of CL-4, indented by two spaces, without a line end
    /// after it. Characters that act on a terminal are escaped, as JSON lets any
    /// be. The members of an object are in the order of their names. An
    /// edge of the bounds that is not a finite number, which only Z can be, is
    /// `null`: JSON has no such number.
    pub fn to_json(&self) -> String {
        let sources: Vec<Value> = self.sources.iter().map(SourceInfo::to_json).collect();
        let object = json!({
            "sources": sources,
            "catalog": {
                "sources": self.sources.len(),
                "point_count": self.point_count,
                "bounds": self.bounds,
                "crs": self.crs.to_json(),
            },
        });
        printable_json(format!("{object:#}"))
    }
}

impl SourceInfo {
    /// What CL-4 gives of a source that is filled: of one of a VPC, the count,
    /// the bounds and the CRS that the VPC declares (IO-47).
    fn of(source: &CatalogSource) -> Self {
        let horizontal = source.bounds();
        // Every field is known: the source is filled.
        let [zmin, zmax] = source.z().unwrap_or([f64::NAN; 2]);
        let scaling = source.scaling().unwrap_or([Scaling::IDENTITY; 3]);
        let records = source.records().unwrap_or_default();
        Self {
            location: source.location().to_string(),
            kind: source.kind().map_or("", |k| k.name()),
            version: source
                .version()
                .map(|(major, minor)| format!("{major}.{minor}")),
            point_format: source.point_format().map_or(0, |f| f.id()),
            point_count: source.point_count(),
            bounds: [
                horizontal.xmin(),
                horizontal.ymin(),
                zmin,
                horizontal.xmax(),
                horizontal.ymax(),
                zmax,
            ],
            scale: scaling.map(|s| s.scale()),
            offset: scaling.map(|s| s.offset()),
            crs: CrsText::of(source.crs()),
            index: source.index().map_or("", |i| i.name()),
            records: records
                .iter()
                .map(|record| RecordText {
                    user_id: text(&record.user_id),
                    record_id: record.record_id,
                    description: text(&record.description),
                    length: record.length,
                })
                .collect(),
        }
    }

    fn to_json(&self) -> Value {
        let records: Vec<Value> = self
            .records
            .iter()
            .map(|r| {
                json!({
                    "user_id": r.user_id,
                    "record_id": r.record_id,
                    "description": r.description,
                    "length": r.length,
                })
            })
            .collect();
        let mut object = json!({
            "location": self.location,
            "kind": self.kind,
            "point_format": self.point_format,
            "point_count": self.point_count,
            "bounds": self.bounds,
            "scale": self.scale,
            "offset": self.offset,
            "crs": self.crs.to_json(),
            "index": self.index,
            "records": records,
        });
        if let Some(version) = &self.version {
            object["version"] = json!(version);
        }
        object
    }
}

impl CrsText {
    fn of(crs: Option<&Crs>) -> Self {
        let Some(crs) = crs else {
            return Self::default();
        };
        let info = crs.info();
        Self {
            wkt: crs.wkt().map(text).unwrap_or_default(),
            horizontal: info.horizontal,
            vertical: info.vertical,
            linear_unit: info
                .linear_unit
                .as_ref()
                .map(|unit| (unit.name.clone(), unit.factor)),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "wkt": self.wkt,
            "horizontal_epsg": self.horizontal,
            "vertical_epsg": self.vertical,
            "linear_unit": self
                .linear_unit
                .as_ref()
                .map(|(name, factor)| json!({ "name": name, "factor": factor })),
        })
    }
}

/// Bytes of a file as text: those that are not UTF-8 become U+FFFD.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

impl fmt::Display for Info {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for source in &self.sources {
            writeln!(f, "{source}")?;
        }
        writeln!(f, "catalog")?;
        writeln!(f, "  sources      {}", self.sources.len())?;
        write_count(f, self.point_count)?;
        write_bounds(f, &self.bounds)?;
        write!(f, "{}", self.crs)
    }
}

impl fmt::Display for SourceInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}", printable(&self.location))?;
        writeln!(f, "  kind         {}", self.kind)?;
        if let Some(version) = &self.version {
            writeln!(f, "  version      {version}")?;
        }
        writeln!(f, "  format       {}", self.point_format)?;
        write_count(f, self.point_count)?;
        write_bounds(f, &self.bounds)?;
        let [x, y, z] = self.scale;
        writeln!(f, "  scale        {x} {y} {z}")?;
        let [x, y, z] = self.offset;
        writeln!(f, "  offset       {x} {y} {z}")?;
        write!(f, "{}", self.crs)?;
        writeln!(f, "  index        {}", self.index)?;
        if self.records.is_empty() {
            writeln!(f, "  records      none")?;
        }
        for (i, record) in self.records.iter().enumerate() {
            let label = if i == 0 { "records" } else { "" };
            write!(
                f,
                "  {label:<12} {} {}, {} bytes",
                printable(&record.user_id),
                record.record_id,
                record.length
            )?;
            if !record.description.is_empty() {
                write!(f, ", {}", printable(&record.description))?;
            }
            writeln!(f)?;
        }
        Ok(())
    }
}

fn write_count(f: &mut fmt::Formatter<'_>, count: Option<u64>) -> fmt::Result {
    match count {
        Some(count) => writeln!(f, "  points       {count}"),
        None => writeln!(f, "  points       not known"),
    }
}

fn write_bounds(f: &mut fmt::Formatter<'_>, bounds: &[f64; 6]) -> fmt::Result {
    let [xmin, ymin, zmin, xmax, ymax, zmax] = bounds;
    writeln!(f, "  x            {xmin} to {xmax}")?;
    writeln!(f, "  y            {ymin} to {ymax}")?;
    writeln!(f, "  z            {zmin} to {zmax}")
}

/// The lines of a CRS: its codes, its unit, its WKT.
impl fmt::Display for CrsText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = |code: Option<u32>| code.map_or("none".to_owned(), |c| c.to_string());
        writeln!(f, "  epsg         {}", code(self.horizontal))?;
        writeln!(f, "  vertical     {}", code(self.vertical))?;
        match &self.linear_unit {
            Some((name, factor)) => writeln!(f, "  unit         {} ({factor} m)", printable(name))?,
            None => writeln!(f, "  unit         none")?,
        }
        let wkt = if self.wkt.is_empty() {
            "none".into()
        } else {
            printable(&self.wkt)
        };
        writeln!(f, "  wkt          {wkt}")
    }
}
