//! `info` (ST-2): a text that describes the source of each chunk, printed in the order
//! of the chunks, once for the pieces of one that was split (EN-12).
//!
//! The layout is that of `src/LASRstages/info.cpp` of lasR at `c16f7aa9` (GPL-3.0,
//! `THIRD_PARTY.md`). Everything in it is of the source and none of the points that
//! are read: they may have lost attributes that no stage uses (EN-11).

use std::collections::HashMap;
use std::fmt::{self, Write};
use std::sync::{Arc, Mutex, PoisonError};

use lasrust_core::flags::Flag;
use lasrust_core::{Crs, PointCloud, Schema, StorageType};
use lasrust_io::CatalogSource;

use super::Refused;
use crate::engine::{Execute, Setup, StageChunk, StageRun};
use crate::pipeline::Operation;
use crate::plan;
use crate::printable;
use crate::reads::{Depths, ReadPlan};
use crate::result::StageResult;
use crate::run::error_of;
use crate::runner::Error;

/// The stage.
pub(super) struct Info<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    /// Its place in the pipeline.
    index: usize,
    /// Those of the sources that were asked for, by their places in the catalog.
    depths: Mutex<HashMap<usize, Option<Arc<Depths>>>>,
}

impl<'p, 'c> Info<'p, 'c> {
    /// Reads the headers that the catalog lacks of what it will describe: a VPC does
    /// not say all of it, and a run without points opens no source (IO-47).
    pub(super) fn new(setup: &Setup<'p, 'c>) -> Result<Self, Refused> {
        let (plan, index) = (setup.plan(), setup.index());
        let catalog = plan.catalog();
        let sources = catalog.sources();
        if sources.iter().any(|source| !source.is_filled()) {
            let mut wanted = vec![false; sources.len()];
            for chunk in plan.chunks().iter() {
                if plan.stopped_at(&chunk).is_none_or(|at| at > index) {
                    wanted[ReadPlan::first_of(&chunk)] = true;
                }
            }
            // The CRS is that of the first source until a stage sets another (DM-39,
            // DM-37). The plan of a run with points has read its header already.
            let mut before = plan.pipeline().stages()[..index].iter();
            let is_set = before.any(|s| matches!(s.operation(), Operation::SetCrs { .. }));
            if let (Some(first), true) = (sources.first(), wanted.contains(&true)) {
                wanted[0] |= !first.is_crs_known() && !is_set;
            }
            let filled = catalog.fill_those(plan.sources(), |source| wanted[source]);
            filled.map_err(|error| Refused {
                stage: setup.name(),
                error: Box::new(error),
            })?;
        }
        Ok(Self {
            plan,
            index,
            depths: Mutex::default(),
        })
    }

    /// The depths of a source, which are listed for its first chunk alone.
    fn depths(&self, source: usize) -> Result<Option<Arc<Depths>>, Error> {
        let known = || self.depths.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(depths) = known().get(&source) {
            return Ok(depths.clone());
        }
        let depths = self.plan.depths(source).map_err(error_of)?.map(Arc::new);
        known().insert(source, depths.clone());
        Ok(depths)
    }
}

/// What the text says of the CRS, the same for every chunk.
struct OfCrs {
    name: String,
    /// The unit of its lengths: `m`, `ft` or `units`.
    unit: &'static str,
}

impl OfCrs {
    fn new(crs: Option<&Crs>) -> Self {
        let Some(crs) = crs else {
            return Self {
                name: "none".to_owned(),
                unit: "units",
            };
        };
        let info = crs.info();
        let codes: Vec<String> = [info.horizontal.or(info.code), info.vertical]
            .into_iter()
            .flatten()
            .map(|code| format!("EPSG:{code}"))
            .collect();
        let name = crs.name().unwrap_or_else(|| match &codes[..] {
            [] => "not known".to_owned(),
            codes => codes.join(" + "),
        });
        let factor = info.linear_unit.as_ref().map(|unit| unit.factor);
        Self {
            name: printable(&name).into_owned(),
            unit: match factor {
                Some(factor) if (factor - 1.0).abs() < 1e-9 => "m",
                // The international foot, that of the US survey, and older ones.
                Some(factor) if (factor - 0.3048).abs() < 1e-5 => "ft",
                _ => "units",
            },
        }
    }
}

/// What was printed so far.
#[derive(Default)]
pub(super) struct Printed {
    /// The index of the last chunk, which its pieces have too.
    chunk: Option<usize>,
    crs: Option<OfCrs>,
}

impl Execute for Info<'_, '_> {
    type State = Option<Arc<Depths>>;
    type Part = ();
    // 32 depths at most, of 16 bytes, which the chunks of a source share: `held` is 0.
    type Output = Option<Arc<Depths>>;
    type Sum = Printed;

    fn begin(&self, chunk: &StageChunk<'_>) -> Result<Self::State, Error> {
        self.depths(ReadPlan::first_of(chunk.plan()))
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, _: &mut Self::State, (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, _: &StageChunk<'_>, depths: Self::State) -> Result<Self::Output, Error> {
        Ok(depths)
    }

    fn join(
        &self,
        run: &StageRun<'_>,
        printed: &mut Printed,
        chunk: &plan::Chunk,
        output: Option<Self::Output>,
    ) -> Result<(), Error> {
        // The first piece that comes here prints: others may be stopped, or fail.
        let Some(depths) = output.filter(|_| printed.chunk != Some(chunk.index())) else {
            return Ok(());
        };
        printed.chunk = Some(chunk.index());
        let crs = match &printed.crs {
            Some(crs) => crs,
            None => printed.crs.insert(OfCrs::new(run.crs()?.as_ref())),
        };
        let source = &self.plan.catalog().sources()[ReadPlan::first_of(chunk)];
        let schema = source.schema();
        let schema = schema.map(|schema| self.plan.schema_at(self.index, schema));
        let text = Text {
            source,
            schema: schema.ok_or(Error::Misused("a source is described without its header"))?,
            depths: depths.as_deref(),
            crs,
        };
        run.print(text.to_string().trim_end());
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, _: Printed) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

/// The text of a source.
struct Text<'t> {
    source: &'t CatalogSource,
    /// Where the stage is.
    schema: Schema,
    depths: Option<&'t Depths>,
    crs: &'t OfCrs,
}

const NOT_KNOWN: &str = "not known";

impl fmt::Display for Text<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (source, unit) = (self.source, self.crs.unit);
        let attributes = self.schema.attributes();
        // With the byte of the flags, as a point is in memory (DM-7).
        let width = 1 + attributes.iter().map(|a| a.storage().size()).sum::<usize>();
        let bounds = source.bounds();
        let area = (bounds.xmax() - bounds.xmin()) * (bounds.ymax() - bounds.ymin());
        // As in the result of `summarise` (ST-3).
        let density = |points: u64| {
            if area > 0.0 {
                points as f64 / area
            } else {
                0.0
            }
        };

        match source.version() {
            Some((major, minor)) => writeln!(f, "Source       : LASF (v{major}.{minor})")?,
            None => writeln!(f, "Source       : EPT")?,
        }
        let points = source.point_count();
        let of_points = |text: &dyn Fn(u64) -> String| points.map_or(NOT_KNOWN.to_owned(), text);
        let size = of_points(&|n| scaled(n as f64 * width as f64, BYTES));
        writeln!(f, "Size         : {size}")?;
        writeln!(
            f,
            "Extent       : {:.2} {:.2} {:.2} {:.2} (xmin, xmax, ymin, ymax)",
            bounds.xmin(),
            bounds.xmax(),
            bounds.ymin(),
            bounds.ymax()
        )?;
        let count = of_points(&|n| scaled(n as f64, NUMBERS));
        writeln!(f, "Points       : {count}")?;
        writeln!(f, "Area         : {area:.1} {unit}²")?;
        let of_area = of_points(&|n| format!("{:.1} pts/{unit}²", density(n)));
        writeln!(f, "Density      : {of_area}")?;
        writeln!(f, "Coord. ref.  : {}", self.crs.name)?;

        if let Some(Depths { spacing, all }) = self.depths {
            writeln!(f, "COPC structure  : octree with {} levels", all.len())?;
            let (mut spacing, mut above) = (*spacing, 0);
            for (level, depth) in all.iter().enumerate() {
                above += depth.points;
                let (points, nodes) = (depth.points, depth.nodes);
                writeln!(f, "    Level {level}: {points} points in {nodes} voxels")?;
                writeln!(f, "       - Point spacing: {spacing:.2} {unit}")?;
                for (name, points) in [("local", points), ("cumulated", above)] {
                    let density = density(points);
                    writeln!(
                        f,
                        "       - Estimated {name} density: {density:.2} pts/{unit}²"
                    )?;
                }
                spacing /= 2.0;
            }
        }

        let flags = self.schema.flags();
        let count = attributes.len() + self.schema.flags().count();
        writeln!(f, "Schema       :")?;
        writeln!(f, "{count} attributes | {width} bytes per point")?;
        let mut line = |name: &str, storage: &dyn fmt::Display, description: &str| {
            let (name, description) = (printable(name), printable(description));
            writeln!(f, " Name: {name:<17} | {storage:<6} | Desc: {description}")
        };
        for attribute in attributes {
            let storage = type_name(attribute.storage());
            line(attribute.name(), &storage, attribute.description())?;
        }
        for flag in flags {
            line(flag.name(), &"bit", of_flag(flag))?;
        }
        Ok(())
    }
}

fn of_flag(flag: Flag) -> &'static str {
    match flag {
        Flag::EdgeOfFlightline => "The last point of a scan line",
        Flag::ScanDirectionFlag => "Direction in which the scanner mirror was moving",
        Flag::Synthetic => "Created by a technique other than direct observation",
        Flag::Keypoint => "A model key-point",
        Flag::Withheld => "To be considered deleted",
        Flag::Overlap => "In the overlap of two or more swaths",
    }
}

/// The names of the types that `add_attribute` takes (ST-5).
fn type_name(storage: StorageType) -> String {
    match storage {
        StorageType::U8 => "uchar",
        StorageType::I8 => "char",
        StorageType::U16 => "ushort",
        StorageType::I16 => "short",
        StorageType::U32 => "uint",
        StorageType::I32 => "int",
        StorageType::U64 => "uint64",
        StorageType::I64 => "int64",
        StorageType::F32 => "float",
        StorageType::F64 => "double",
        StorageType::Bytes(width) => return format!("{width} bytes"),
    }
    .to_owned()
}

const BYTES: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
const NUMBERS: [&str; 5] = ["", "thousands", "millions", "billions", "trillions"];

/// A number in the largest unit of which it has one, each a thousand of the last.
fn scaled(mut value: f64, units: [&str; 5]) -> String {
    let mut at = 0;
    while value >= 1000.0 && at + 1 < units.len() {
        value /= 1000.0;
        at += 1;
    }
    let mut text = format!("{value:.2}");
    if !units[at].is_empty() {
        let _ = write!(text, " {}", units[at]);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_have_the_largest_unit_of_which_they_have_one() {
        let bytes = |n: f64| scaled(n, BYTES);
        assert_eq!(bytes(0.0), "0.00 B");
        assert_eq!(bytes(999.0), "999.00 B");
        assert_eq!(bytes(1000.0), "1.00 kB");
        assert_eq!(bytes(999.0e9), "999.00 GB");
        assert_eq!(bytes(1.0e12), "1.00 TB");
        // No unit is above the last.
        assert_eq!(bytes(12.5e18), "12500000.00 TB");
        assert_eq!(scaled(999.0, NUMBERS), "999.00");
        assert_eq!(scaled(2.5e12, NUMBERS), "2.50 trillions");
    }

    #[test]
    fn what_is_said_of_a_crs() {
        let of = |text: &str| {
            let crs = Crs::given(None, Some(text)).unwrap().unwrap().crs;
            let of = OfCrs::new(Some(&crs));
            (of.name, of.unit)
        };
        let with = |unit: &str| {
            let geographic = r#"GEOGCS["g",DATUM["d",SPHEROID["s",6378137,298.257]],PRIMEM["p",0],UNIT["degree",0.0174532925199433]]"#;
            of(&format!(
                r#"PROJCS["a",{geographic},PROJECTION["Transverse_Mercator"],UNIT["u",{unit}]]"#
            ))
        };
        for (unit, expected) in [
            ("1", "m"),
            ("0.3048", "ft"),
            // Of the survey of the US.
            ("0.304800609601219", "ft"),
            // A link and a yard are neither.
            ("0.201168", "units"),
            ("0.9144", "units"),
        ] {
            assert_eq!(with(unit), ("a".to_owned(), expected), "{unit}");
        }
        let hostile = "GEOGCS[\"\u{1b}[2J\",DATUM[\"d\",SPHEROID[\"s\",6378137,298.257]],\
                       PRIMEM[\"p\",0],UNIT[\"degree\",0.0174532925199433]]";
        assert_eq!(of(hostile), (r"\u{1b}[2J".to_owned(), "units"));
        // Without a name, the code of its horizontal part, which one of the whole CRS
        // does not hide.
        let table = Crs::given(Some(26917), None).unwrap().unwrap().crs;
        let part = String::from_utf8(table.wkt().unwrap().to_vec()).unwrap();
        let vertical =
            r#"VERT_CS["b",VERT_DATUM["c",2005],UNIT["metre",1],AUTHORITY["EPSG","5703"]]"#;
        let compound = format!(r#"COMPD_CS["",{part},{vertical}]"#);
        let crs = Crs::given(Some(32617), Some(&compound))
            .unwrap()
            .unwrap()
            .crs;
        assert_eq!(crs.info().code, Some(32617));
        assert_eq!(OfCrs::new(Some(&crs)).name, "EPSG:26917 + EPSG:5703");
        let none = OfCrs::new(None);
        assert_eq!((none.name.as_str(), none.unit), ("none", "units"));
    }
}
