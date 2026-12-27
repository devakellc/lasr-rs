//! `write_vpc` (ST-43): lists the files of the run in a virtual point cloud, a STAC
//! collection with the box of each file, its CRS and its footprint in WGS 84.

use std::error::Error as StdError;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use lasrust_core::attribute::canonical;
use lasrust_core::crs::{Crs, Transform};
use lasrust_core::{BoundingBox, GpsTimeType, PointCloud};
use lasrust_io::las::Selection;
use lasrust_io::{CatalogSource, Location, SourceKind};
use serde_json::{Map, Value, json};

use super::raster_files::of_output;
use crate::engine::{Execute, Setup, StageChunk, StageRun};
use crate::output::{OutputFile, OutputPath};
use crate::pipeline::Operation;
use crate::plan;
use crate::reads::{ReadPlan, metres_of_height};
use crate::result::StageResult;
use crate::runner::Error;

type Refusal = Box<dyn StdError + Send + Sync>;

/// The files whose dates are read at once.
const AT_ONCE: usize = 16;

/// The adjusted standard GPS time 0 in seconds since 1970, without leap seconds.
const GPS_EPOCH: f64 = 315_964_800.0 + 1e9;

const SECONDS_OF_DAY: f64 = 86_400.0;

/// The stage.
pub(super) struct WriteVpc<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    path: OutputPath,
    use_gpstime: bool,
    /// The files, but for their dates.
    items: Vec<Item>,
}

/// What the catalog knows of a file.
struct Item {
    id: String,
    href: String,
    count: u64,
    is_indexed: bool,
    /// Of a file with points.
    place: Option<Place>,
    crs: Arc<Declared>,
}

struct Place {
    bounds: BoundingBox,
    z: [f64; 2],
    /// The corners in WGS 84, from the lowest X and Y against the clock.
    corners: [(f64, f64); 4],
}

/// A CRS that files share.
struct Declared {
    crs: Crs,
    to_wgs84: Transform,
    metres_of_height: f64,
}

impl Declared {
    fn new(crs: Crs) -> Result<Self, Refusal> {
        let to_wgs84 = Transform::new(&crs, &Crs::from_codes(Some(4326), None));
        Ok(Self {
            to_wgs84: to_wgs84
                .map_err(|error| format!("it needs the places of the files in WGS 84: {error}"))?,
            metres_of_height: metres_of_height(Some(&crs)),
            crs,
        })
    }
}

impl<'p, 'c> WriteVpc<'p, 'c> {
    pub(super) fn new(setup: &Setup<'p, 'c>) -> Result<Self, Refusal> {
        let (plan, index) = (setup.plan(), setup.index());
        let missing = || Refusal::from("a stage without an output is planned");
        let Operation::WriteVpc {
            absolute_path,
            use_gpstime,
        } = setup.stage().operation()
        else {
            return Err(missing());
        };
        let path = plan.outputs().of_run(index).ok_or_else(missing)?.clone();
        let before = || plan.pipeline().stages()[..index].iter();
        if before().any(|s| matches!(s.operation(), Operation::TransformCrs { .. })) {
            let reason = "it lists the files that the run reads, which are not in the CRS of the \
                          `transform_crs` before it: put it before that stage, or list the new \
                          files in a second run";
            return Err(reason.into());
        }
        let is_set = before().any(|s| matches!(s.operation(), Operation::SetCrs { .. }));
        let makes_indexes = (plan.pipeline().stages().iter())
            .any(|s| matches!(s.operation(), Operation::WriteLax { .. }));
        plan.catalog().fill_all(plan.sources())?;

        let of_run = if is_set { setup.crs()? } else { None };
        let directory = path.target().parent().unwrap_or(Path::new("/")).to_owned();
        let mut last: Option<Arc<Declared>> = None;
        let mut items = Vec::with_capacity(plan.catalog().sources().len());
        for source in plan.catalog().sources() {
            let location = source.location();
            let of_file = |reason: String| Refusal::from(format!("{location}: {reason}"));
            if source.kind() == Some(SourceKind::Ept) {
                let reason = "a virtual point cloud lists files, and this is an EPT dataset";
                return Err(of_file(reason.into()));
            }
            let Some(crs) = of_run.as_ref().or_else(|| source.crs()) else {
                let reason = "it has no CRS that is known, and a virtual point cloud needs one: \
                              give it with a `set_crs` before the stage";
                return Err(of_file(reason.into()));
            };
            let declared = match &last {
                Some(last) if last.crs == *crs => Arc::clone(last),
                _ => {
                    let new = Declared::new(crs.clone());
                    Arc::new(new.map_err(|error| of_file(error.to_string()))?)
                }
            };
            last = Some(Arc::clone(&declared));
            let count = source.point_count().unwrap_or(0);
            let place = match count {
                0 => None,
                _ => Some(Place::of(source, &declared.to_wgs84).map_err(of_file)?),
            };
            items.push(Item {
                id: id(location),
                href: href(location, &directory, *absolute_path).map_err(of_file)?,
                count,
                is_indexed: makes_indexes || source.is_indexed() == Some(true),
                place,
                crs: declared,
            });
        }
        Ok(Self {
            plan,
            path,
            use_gpstime: *use_gpstime,
            items,
        })
    }

    /// The date of a file: that of its header, or with `use_gpstime` that of its first
    /// point; and why it is not the second where it was asked for.
    fn date(&self, index: usize) -> Result<(String, Option<NoTime>), Error> {
        let of_source = |error: lasrust_io::Error| Error::Run(Box::new(error));
        let plan = self.plan;
        let file = plan.catalog().open(index, plan.sources());
        let file = file.map_err(of_source)?;
        let of_header = || {
            let header = file.header();
            of_day_of_year(header.creation_year(), header.creation_day())
        };
        if !self.use_gpstime {
            return Ok((of_header(), None));
        }
        let encoding = self.plan.catalog().sources()[index].gps_encoding();
        if encoding != Some(GpsTimeType::AdjustedStandard) {
            return Ok((of_header(), Some(NoTime::Encoding)));
        }
        let mut time = [0.0];
        if file.point_count() > 0 {
            let name = canonical::GPS_TIME;
            let selected = file.select(&Selection::of([name.name()]));
            let cloud = file.read(0..1, &selected).map_err(of_source)?;
            if let Some(id) = cloud.schema().find(name.name()) {
                let of_stage = |error| Error::Stage(Box::new(error));
                cloud.read_f64(id, 0, &mut time).map_err(of_stage)?;
            }
        }
        Ok(match of_gps_time(time[0]) {
            Some(date) => (date, None),
            None => (of_header(), Some(NoTime::Zero)),
        })
    }

    /// The dates of all files, a few at once.
    fn dates(&self, run: &StageRun<'_>) -> Result<Vec<(String, Option<NoTime>)>, Error> {
        let mut all = Vec::with_capacity(self.items.len());
        while all.len() < self.items.len() {
            run.check()?;
            let some = all.len()..self.items.len().min(all.len() + AT_ONCE);
            // They wait for the disk or the network, which no thread of the pool does (EN-19).
            let dates = std::thread::scope(|scope| {
                let started: Vec<_> = some
                    .map(|index| scope.spawn(move || self.date(index)))
                    .collect();
                let ended = started.into_iter().map(|thread| {
                    let ended = thread.join();
                    ended.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                });
                ended.collect::<Result<Vec<_>, _>>()
            })?;
            all.extend(dates);
        }
        Ok(all)
    }
}

/// Why the date of a file is not that of its first point.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NoTime {
    /// It has no times, or those of a week.
    Encoding,
    /// The first is 0, or no time at all.
    Zero,
}

impl Place {
    fn of(source: &CatalogSource, to_wgs84: &Transform) -> Result<Self, String> {
        let bounds = source.bounds();
        let (low, high) = (
            [bounds.xmin(), bounds.ymin()],
            [bounds.xmax(), bounds.ymax()],
        );
        let mut corners = [(0.0, 0.0); 4];
        let places = [low, [high[0], low[1]], high, [low[0], high[1]]];
        for (corner, [x, y]) in corners.iter_mut().zip(places) {
            *corner = to_wgs84.at(x, y).ok_or(
                "its box has no place in WGS 84: its CRS may be a wrong one, which a `set_crs` \
                 before the stage corrects",
            )?;
        }
        Ok(Self {
            bounds,
            z: source.z().unwrap_or_default(),
            corners,
        })
    }
}

/// The name of the file without its extension, nor that of COPC.
fn id(location: &Location) -> String {
    let name = match location {
        Location::Local(path) => {
            let name = path.given().file_name().unwrap_or_default();
            name.to_string_lossy().into_owned()
        }
        remote => {
            let shown = remote.to_string();
            shown.rsplit('/').next().unwrap_or_default().to_owned()
        }
    };
    let stem = name.rsplit_once('.').map_or(&*name, |(stem, _)| stem);
    let is_copc = stem.len() > 5 && stem.to_ascii_lowercase().ends_with(".copc");
    let end = if is_copc { stem.len() - 5 } else { stem.len() };
    stem[..end].to_owned()
}

/// Where the list says that a file is: a full location, or for a file of this machine the
/// way from the directory of the list.
fn href(location: &Location, directory: &Path, is_absolute: bool) -> Result<String, String> {
    let path = match location {
        Location::Local(path) => path.on_disk().into_owned(),
        // Shown without it: the list would hold it for everybody.
        Location::Http(url) if url.has_query() || url.has_user_info() => {
            return Err(
                "its URL holds a query or a password, which the virtual point cloud would show \
                 to everyone who has it"
                    .into(),
            );
        }
        remote => return Ok(remote.to_string()),
    };
    let text = |path: &Path| {
        let text = path.to_str().map(str::to_owned);
        text.ok_or_else(|| "its name is not text that JSON can hold".to_owned())
    };
    let failed = |error: std::io::Error| format!("its directory cannot be found: {error}");
    if !is_absolute {
        // The links of the directories count, since `..` goes by what they lead to; one of
        // the file does not, beside which its index is.
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        let parent = parent.unwrap_or(Path::new("."));
        let parent = parent.canonicalize().map_err(failed)?;
        let directory = existing(directory).map_err(failed)?;
        if let Some(way) = way(&directory, &parent) {
            let way = text(&way.join(path.file_name().unwrap_or_default()))?;
            let way = if cfg!(windows) {
                way.replace('\\', "/")
            } else {
                way
            };
            return Ok(format!("./{way}"));
        }
    }
    text(&std::path::absolute(&path).map_err(failed)?)
}

/// A directory with its links followed as far as it exists.
fn existing(directory: &Path) -> std::io::Result<PathBuf> {
    for parent in directory.ancestors() {
        if let Ok(found) = parent.canonicalize() {
            return Ok(match directory.strip_prefix(parent) {
                Ok(rest) if !rest.as_os_str().is_empty() => found.join(rest),
                _ => found,
            });
        }
    }
    directory.canonicalize()
}

/// The way from one directory to another, both absolute; `None` between two drives.
fn way(from: &Path, to: &Path) -> Option<PathBuf> {
    let (from, to): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let is_root =
        |component: &Component<'_>| matches!(component, Component::RootDir | Component::Prefix(_));
    if shared == 0 || from[shared..].iter().chain(&to[shared..]).any(is_root) {
        return None;
    }
    let up = from[shared..].iter().map(|_| Component::ParentDir);
    Some(up.chain(to[shared..].iter().copied()).collect())
}

/// The date that no file has, where nothing is known: STAC asks for one.
const NO_DATE: &str = "0001-01-01T00:00:00Z";

/// The date of a header, whose days begin at 1; a day of 0 is that too.
fn of_day_of_year(year: u16, day: u16) -> String {
    if !(1..=9999).contains(&year) {
        return NO_DATE.into();
    }
    let year = i64::from(year);
    let before = 365 * (year - 1) + (year - 1) / 4 - (year - 1) / 100 + (year - 1) / 400;
    // From 1 January of the year 1 to that of 1970.
    of_days(before - 719_162 + i64::from(day.max(1)) - 1).unwrap_or_else(|| NO_DATE.into())
}

/// The day of an adjusted standard GPS time; `None` for 0, which stands for none, and for
/// what is no time.
fn of_gps_time(time: f64) -> Option<String> {
    let days = ((time + GPS_EPOCH) / SECONDS_OF_DAY).floor();
    let is_time = time != 0.0 && days.abs() < 1e7;
    is_time.then(|| of_days(days as i64)).flatten()
}

/// The date so many days after 1 January 1970, in the years that a date can have.
fn of_days(days: i64) -> Option<String> {
    // Of years that begin in March, in eras of 400 (Howard Hinnant's `civil_from_days`).
    let days = days + 719_468;
    let (era, day) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (year, month) = match month {
        0..=9 => (era * 400 + year, month + 3),
        _ => (era * 400 + year + 1, month - 9),
    };
    let is_year = (1..=9999).contains(&year);
    is_year.then(|| format!("{year:04}-{month:02}-{day:02}T00:00:00Z"))
}

/// A degree with nine decimals, a tenth of a millimetre.
fn degrees(value: f64) -> f64 {
    (value * 1e9).round() / 1e9
}

impl Item {
    fn json(&self, date: &str) -> Value {
        let mut properties = Map::new();
        let mut put = |key: &str, value: Value| properties.insert(key.into(), value);
        put("datetime", date.into());
        put("pc:count", self.count.into());
        put("pc:type", "lidar".into());
        if self.is_indexed {
            put("index:indexed", true.into());
        }
        let crs = &self.crs.crs;
        if let Some(wkt) = crs.wkt() {
            let wkt = String::from_utf8_lossy(wkt);
            put("proj:wkt2", wkt.trim_end_matches('\0').into());
        }
        let info = crs.info();
        if let Some(code) = info.code.or(info.horizontal) {
            put("proj:epsg", code.into());
        }
        let mut item = json!({
            "type": "Feature",
            "stac_version": "1.0.0",
            "stac_extensions": [
                "https://stac-extensions.github.io/pointcloud/v2.0.0/schema.json",
                "https://stac-extensions.github.io/projection/v1.1.0/schema.json",
            ],
            "id": self.id,
            "geometry": null,
            "links": [],
            "assets": {"data": {"href": self.href, "roles": ["data"]}},
        });
        if let Some(Place { bounds, z, corners }) = &self.place {
            let bounds = [
                bounds.xmin(),
                bounds.ymin(),
                z[0],
                bounds.xmax(),
                bounds.ymax(),
                z[1],
            ];
            put("proj:bbox", bounds.to_vec().into());
            let corners = corners.map(|(x, y)| [degrees(x), degrees(y)]);
            let ring: Vec<_> = corners.iter().chain(&corners[..1]).collect();
            item["geometry"] = json!({"type": "Polygon", "coordinates": [ring]});
            let ends = |axis: usize| {
                let of = corners.iter().map(|corner| corner[axis]);
                of.fold([f64::INFINITY, f64::NEG_INFINITY], |[a, b], v| {
                    [a.min(v), b.max(v)]
                })
            };
            let ([west, east], [south, north]) = (ends(0), ends(1));
            let [low, high] = z.map(|z| (z * self.crs.metres_of_height * 1e3).round() / 1e3);
            item["bbox"] = json!([west, south, low, east, north, high]);
        }
        item["properties"] = properties.into();
        item
    }
}

impl Execute for WriteVpc<'_, '_> {
    type State = ();
    type Part = ();
    type Output = ();
    type Sum = Option<OutputFile>;

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, _: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        _: &mut Self::Sum,
        _: &plan::Chunk,
        _: Option<()>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Self::Sum) -> Result<(), Error> {
        let dates = self.dates(run)?;
        for (why, says) in [
            (NoTime::Encoding, "have no adjusted standard GPS times"),
            (NoTime::Zero, "have a first point without a GPS time"),
        ] {
            let count = dates.iter().filter(|(_, no)| *no == Some(why)).count();
            if count > 0 {
                let all = dates.len();
                run.warn(format!(
                    "{}: {count} of {all} files {says}, and are listed with the date of their \
                     header",
                    run.name()
                ));
            }
        }
        let mut out = run.files().create(&self.path).map_err(of_output)?;
        let mut write = |text: &str| {
            let written = out.write_all(text.as_bytes());
            written.map_err(|error| Error::Run(Box::new(error)))
        };
        write("{\"type\": \"FeatureCollection\", \"features\": [\n")?;
        for (index, (item, (date, _))) in self.items.iter().zip(&dates).enumerate() {
            let end = if index + 1 < self.items.len() {
                ",\n"
            } else {
                "\n"
            };
            write(&format!("{}{end}", item.json(date)))?;
        }
        write("]}\n")?;
        *sum = Some(out);
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, sum: Self::Sum) -> Result<Option<StageResult>, Error> {
        let mut files = Vec::new();
        if let Some(file) = sum {
            file.commit().map_err(of_output)?;
            files.push(self.path.name().to_owned());
        }
        Ok(Some(StageResult::WriteVpc(files)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        for (year, day, date) in [
            (2018, 1, "2018-01-01"),
            (2018, 0, "2018-01-01"),
            (2020, 60, "2020-02-29"),
            (2021, 60, "2021-03-01"),
            (2000, 366, "2000-12-31"),
            (1, 1, "0001-01-01"),
            (0, 200, "0001-01-01"),
            (12_000, 1, "0001-01-01"),
        ] {
            let found = of_day_of_year(year, day);
            assert_eq!(found, format!("{date}T00:00:00Z"), "{year} {day}");
        }
        // 2011-09-14 01:46:40, of GPS time without leap seconds.
        assert_eq!(of_gps_time(1e-3).unwrap(), "2011-09-14T00:00:00Z");
        assert_eq!(of_gps_time(-1e9).unwrap(), "1980-01-06T00:00:00Z");
        for time in [0.0, f64::NAN, f64::INFINITY, 1e300, -1e12] {
            assert_eq!(of_gps_time(time), None, "{time}");
        }
    }

    #[test]
    fn ids() {
        for (name, is) in [
            ("a/b.las", "b"),
            ("b.copc.laz", "b"),
            ("b.1.LAZ", "b.1"),
            (".copc.laz", ".copc"),
            ("s3://bucket/x/y.laz", "y"),
            ("https://h/y.copc.laz?a=1", "y"),
        ] {
            assert_eq!(id(&Location::parse(name).unwrap()), is, "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn ways() {
        for (from, to, is) in [
            ("/a/b", "/a/b", ""),
            ("/a/b", "/a/c/d", "../c/d"),
            ("/a/b/c", "/a", "../.."),
            ("/", "/a", "a"),
        ] {
            let found = way(Path::new(from), Path::new(to));
            assert_eq!(found, Some(PathBuf::from(is)), "{from} {to}");
        }
    }
}
