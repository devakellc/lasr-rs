//! What `lasrust info` prints (CL-4): the headers of the sources and what their
//! catalog says of them together.
//!
//! It is here (D100) because the command line depends on this crate alone (AR-1) and because
//! JSON is written here and in lasrust-io only (QR-12).
//!
//! Everything comes from the catalog ([`Catalog`], IO-43 to IO-47), which is
//! built with the records of its files, past those that cannot be read
//! ([`Catalog::build_readable`]), and opens each file once: what is told of a
//! source is told of one file, though another may take its place meanwhile, and
//! a remote one costs its requests once. No point is read.

use std::fmt;

use lasrust_core::attribute::Scaling;
use lasrust_core::crs::Crs;
use lasrust_io::{
    ByteSources, Catalog, CatalogOptions, CatalogSource, Error, Location, Unreadable, Warning,
};
use serde_json::{Value, json};

use crate::printable;
use crate::printable::printable_json;

/// The headers of the sources of a catalog, the catalog, and the sources that
/// could not be read (CL-4).
/// [`to_json`](Self::to_json) gives them as JSON, `Display` as text.
#[derive(Clone, Debug)]
pub struct Info {
    sources: Vec<SourceInfo>,
    unreadable: Vec<UnreadableText>,
    /// `None` when an EPT dataset does not say.
    point_count: Option<u64>,
    /// `None` when no source is left.
    bounds: Option<[f64; 6]>,
    crs: CrsText,
    warnings: Vec<Warning>,
}

/// A source that could not be read, in the form of CL-4.
#[derive(Clone, Debug)]
struct UnreadableText {
    /// As the message shows it (IO-4).
    location: String,
    error: String,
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
    /// each of its sources. One that cannot be read does not hide the others
    /// (D104, D164): it is in [`unreadable`](Self::unreadable).
    ///
    /// # Errors
    ///
    /// Those of [`Catalog::build_readable`]: what concerns no single source.
    pub fn read(inputs: &[Location], sources: &ByteSources) -> Result<Self, Error> {
        let options = CatalogOptions {
            records: true,
            ..CatalogOptions::default()
        };
        let readable = Catalog::build_readable(inputs, sources, options)?;
        let mut warnings = readable.warnings();
        // Those of S3 access, which are of no source (D51, D98).
        warnings.extend(sources.warnings());
        let catalog = readable.catalog.as_ref();
        let infos: Vec<SourceInfo> = catalog
            .map(Catalog::sources)
            .unwrap_or_default()
            .iter()
            .map(SourceInfo::of)
            .collect();
        // `f64::min` and `max` pass over an edge that is not a number.
        let z = |edge: usize, pick: fn(f64, f64) -> f64| {
            infos.iter().map(|i| i.bounds[edge]).fold(f64::NAN, pick)
        };
        Ok(Self {
            point_count: catalog.map_or(Some(0), Catalog::point_count),
            bounds: catalog.map(Catalog::bounds).map(|horizontal| {
                [
                    horizontal.xmin(),
                    horizontal.ymin(),
                    z(2, f64::min),
                    horizontal.xmax(),
                    horizontal.ymax(),
                    z(5, f64::max),
                ]
            }),
            crs: CrsText::of(catalog.and_then(Catalog::crs)),
            sources: infos,
            unreadable: readable.unreadable.iter().map(UnreadableText::of).collect(),
            warnings,
        })
    }

    /// How many sources there are, those that could not be read included.
    pub(crate) fn given(&self) -> usize {
        self.sources.len() + self.unreadable.len()
    }

    /// What to say of each source that could not be read, in catalog order:
    /// its error, after its name when the error does not hold it.
    pub fn unreadable(&self) -> impl ExactSizeIterator<Item = String> {
        self.unreadable.iter().map(|source| {
            if source.error.contains(&source.location) {
                source.error.clone()
            } else {
                format!("{}: {}", source.location, source.error)
            }
        })
    }

    /// What was tolerated in the sources, in the order it was found, then what
    /// is counted over all of them, then what concerns S3 access.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// The JSON object of CL-4, indented by two spaces, without a line end
    /// after it. Characters that act on a terminal are escaped, as JSON lets any
    /// be. The members of an object are in the order of their names. Without a
    /// source the bounds are `null`. An
    /// edge of the bounds that is not a finite number, which only Z can be, is
    /// `null`: JSON has no such number.
    pub fn to_json(&self) -> String {
        let sources: Vec<Value> = self.sources.iter().map(SourceInfo::to_json).collect();
        let unreadable: Vec<Value> = self
            .unreadable
            .iter()
            .map(|u| json!({ "location": u.location, "error": u.error }))
            .collect();
        let object = json!({
            "sources": sources,
            "unreadable": unreadable,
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

impl UnreadableText {
    fn of(source: &Unreadable) -> Self {
        Self {
            location: source.name(),
            error: source.error.to_string(),
        }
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
        // The totals are without them.
        if !self.unreadable.is_empty() {
            writeln!(f, "  unreadable   {}", self.unreadable.len())?;
        }
        write_count(f, self.point_count)?;
        match &self.bounds {
            Some(bounds) => write_bounds(f, bounds)?,
            None => writeln!(f, "  bounds       none")?,
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A dataset that is too large (D159), a hierarchy of 100 MB and more, is
    /// named once by its `ept.json` on standard error, in the text and in the
    /// JSON, without its query string.
    #[test]
    fn a_dataset_that_is_too_large_is_named() {
        let location = Location::parse("https://u:SECRET@host/d/ept.json?sig=SECRET").unwrap();
        let shown = "https://host/d/ept.json";
        let reason = "its hierarchy is too large".to_owned();
        let error = Error::EptTooLarge {
            location: location.to_string(),
            reason,
        };
        let info = Info {
            sources: Vec::new(),
            unreadable: vec![UnreadableText::of(&Unreadable { location, error })],
            point_count: Some(0),
            bounds: None,
            crs: CrsText::default(),
            warnings: Vec::new(),
        };
        let message = format!("cannot read {shown}: its hierarchy is too large");
        assert_eq!(info.unreadable().collect::<Vec<_>>(), [message.as_str()]);
        let json: Value = serde_json::from_str(&info.to_json()).unwrap();
        let expected = json!([{ "location": shown, "error": message }]);
        assert_eq!(json["unreadable"], expected);
        let text = info.to_string();
        assert!(
            text.contains("  unreadable   1\n  points       0\n"),
            "{text}"
        );
        assert!(!format!("{text}{json}").contains("SECRET"));
    }
}
