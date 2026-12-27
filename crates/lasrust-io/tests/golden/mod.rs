//! The golden files of `tests/golden` and the deviations of their cases, as
//! `tests/golden/README.md` describes them, for the tests of every crate.
//!
//! It belongs to no crate, like the test server: a test target includes this
//! file with `#[path]` (`#[path = "../golden/mod.rs"] mod golden;` from a
//! test of lasrust-io, `../../lasrust-io/tests/golden/mod.rs` from another crate)
//! and takes `serde_json` as a development dependency. It also needs
//! `lasrust-core`, which every crate above it has.
//!
//! [`Case`] says which fields of a case's golden files a test must not
//! compare, from the `deviations` entries of `tests/golden/manifest.json`
//! and nothing else: a test compares every other field exactly, or within
//! the tolerances of the README, and checks the fields an entry names
//! against the specification instead. [`Digest`] computes the per-attribute
//! sums and digests of a point cloud in the form of the golden summaries of
//! point clouds (`points.attributes`) and of `tests/golden/inputs`.

#![allow(dead_code)]

pub mod sha256;

use std::fs;
use std::path::{Path, PathBuf};

use lasrust_core::cloud::PointCloud;
use lasrust_core::column::Values;
use lasrust_core::flags::Flag;
use lasrust_core::record::Record;
use lasrust_core::schema::AttributeId;
use serde_json::Value;

/// The root of the repository.
pub fn repository() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    root.canonicalize().unwrap_or(root)
}

/// A path under the root of the repository, from `/`-separated parts.
pub fn path(relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(repository(), |path, part| path.join(part))
}

/// The JSON of a file.
pub fn json(path: &Path) -> Value {
    let text =
        fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// `tests/golden/manifest.json`.
pub struct Manifest {
    value: Value,
}

impl Manifest {
    /// Reads the manifest.
    pub fn load() -> Self {
        Self {
            value: json(&path("tests/golden/manifest.json")),
        }
    }

    /// The case `id`, which must have golden files.
    pub fn case(&self, id: &str) -> Case {
        let entry = self.value["cases"]
            .get(id)
            .unwrap_or_else(|| panic!("no golden case {id}"));
        let deviations = entry["deviations"]
            .as_array()
            .map(|list| list.iter().map(Deviation::from_json).collect())
            .unwrap_or_default();
        Case {
            id: id.to_owned(),
            dir: path("tests/golden").join(id),
            files: entry["files"]
                .as_array()
                .map(|f| {
                    f.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            deviations,
            sha256: entry["sha256"].clone(),
        }
    }

    /// The identifiers of every case with golden files.
    pub fn cases(&self) -> Vec<String> {
        self.value["cases"]
            .as_object()
            .map(|c| c.keys().cloned().collect())
            .unwrap_or_default()
    }
}

/// The cells of a band that a deviation names.
#[derive(Clone, Debug, PartialEq)]
pub enum Cells {
    /// Every cell; the grid itself may differ.
    All,
    /// These `[row, column]` cells, rows from the north.
    Some(Vec<[u64; 2]>),
}

/// One entry of `deviations`.
#[derive(Clone, Debug, PartialEq)]
pub struct Deviation {
    /// Rows of section 12, open questions, requirements.
    pub ids: Vec<String>,
    /// What differs, in words.
    pub touches: String,
    /// The fields a test must not compare.
    pub fields: Vec<String>,
    /// The cells of each `#band:` field.
    pub cells: Vec<(String, Cells)>,
}

impl Deviation {
    fn from_json(v: &Value) -> Self {
        let strings = |key: &str| -> Vec<String> {
            v[key]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        };
        let cells = v["cells"]
            .as_object()
            .map(|o| {
                o.iter()
                    .map(|(field, cells)| {
                        let cells = match cells {
                            Value::String(s) if s == "all" => Cells::All,
                            Value::Array(list) => Cells::Some(
                                list.iter()
                                    .filter_map(|c| {
                                        Some([c.get(0)?.as_u64()?, c.get(1)?.as_u64()?])
                                    })
                                    .collect(),
                            ),
                            other => panic!("cells of {field}: {other}"),
                        };
                        (field.clone(), cells)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            ids: strings("ids"),
            touches: v["touches"].as_str().unwrap_or_default().to_owned(),
            fields: strings("fields"),
            cells,
        }
    }
}

/// A golden case: its files and its deviations.
pub struct Case {
    /// Its identifier, the name of its directory.
    pub id: String,
    /// Its directory, `tests/golden/<id>`.
    pub dir: PathBuf,
    /// Its golden files.
    pub files: Vec<String>,
    /// Its deviations.
    pub deviations: Vec<Deviation>,
    /// The digest of each file, for a case that another run does not repeat.
    pub sha256: Value,
}

impl Case {
    /// `result.json`.
    pub fn result(&self) -> Value {
        json(&self.dir.join("result.json"))
    }

    /// The summary of the point cloud or the header of the raster that the
    /// case wrote as `file`: `<file>.json`.
    pub fn summary(&self, file: &str) -> Value {
        json(&self.dir.join(format!("{file}.json")))
    }

    /// Whether a deviation names exactly this field.
    pub fn names(&self, field: &str) -> bool {
        self.deviations
            .iter()
            .any(|d| d.fields.iter().any(|f| f == field))
    }

    /// The deviations that name exactly this field, for messages.
    pub fn ids_of(&self, field: &str) -> Vec<&str> {
        self.deviations
            .iter()
            .filter(|d| d.fields.iter().any(|f| f == field))
            .flat_map(|d| d.ids.iter().map(String::as_str))
            .collect()
    }

    /// Whether a test must not compare the value at this JSON pointer of
    /// `result.json`: the deviations name it, a pointer above it (arrays of
    /// different lengths, for example), or the whole of `result.json`.
    pub fn skips_pointer(&self, pointer: &str) -> bool {
        self.names("result.json")
            || self.deviations.iter().flat_map(|d| &d.fields).any(|f| {
                f.starts_with('/')
                    && (pointer == f
                        || pointer
                            .strip_prefix(f.as_str())
                            .is_some_and(|rest| rest.starts_with('/')))
            })
    }

    /// Whether a test must not compare a key of the header of `file`
    /// (`crs.vertical_epsg` names a nested key).
    pub fn skips_header(&self, file: &str, key: &str) -> bool {
        self.names(file)
            || self.names(&format!("{file}#header"))
            || self.names(&format!("{file}#header:{key}"))
    }

    /// Whether a test must not compare the records of `file`.
    pub fn skips_records(&self, file: &str) -> bool {
        self.names(file) || self.names(&format!("{file}#records"))
    }

    /// Whether a test must not compare an attribute of the points of
    /// `file`.
    pub fn skips_attribute(&self, file: &str, name: &str) -> bool {
        self.names(file) || self.names(&format!("{file}#attribute:{name}"))
    }

    /// Whether a test must not compare the count, the bounds and the record
    /// digests of the points of `file`.
    pub fn skips_points(&self, file: &str) -> bool {
        self.names(file) || self.names(&format!("{file}#points"))
    }

    /// Whether a test must compare the points of `file` as a multiset alone.
    pub fn skips_order(&self, file: &str) -> bool {
        self.names(&format!("{file}#order"))
    }

    /// Whether a test must not compare the extra-bytes digests of `file`.
    pub fn skips_extra_bytes(&self, file: &str) -> bool {
        self.names(file) || self.names(&format!("{file}#extra_bytes"))
    }

    /// The cells of a band of `file` that a test must not compare: none,
    /// some, or all of them.
    pub fn skipped_cells(&self, file: &str, band: &str) -> Option<Cells> {
        if self.names(file) {
            return Some(Cells::All);
        }
        let field = format!("{file}#band:{band}");
        let mut out: Option<Cells> = None;
        for d in &self.deviations {
            for (f, cells) in &d.cells {
                if *f != field {
                    continue;
                }
                out = Some(match (out, cells) {
                    (Some(Cells::All), _) | (_, Cells::All) => Cells::All,
                    (Some(Cells::Some(mut a)), Cells::Some(b)) => {
                        a.extend(b);
                        Cells::Some(a)
                    }
                    (None, Cells::Some(b)) => Cells::Some(b.clone()),
                });
            }
        }
        out
    }
}

/// A raster that lasR may not repeat: the cells of its first run, and the
/// range over several runs of those that were not the same in all
/// (tests/golden/README.md, "Cells that lasR does not repeat").
pub struct Ranges {
    /// The number of cells of a band.
    pub cells: usize,
    /// How many runs the ranges are of, 1 without a file of ranges.
    pub runs: u64,
    /// Whether a cell has the lowest or the highest value of its range, and
    /// none between.
    pub two_values: bool,
    bands: Vec<RangeBand>,
}

struct RangeBand {
    nodata: f32,
    /// Lowest, highest, whether a run left the cell empty; the lowest is above
    /// the highest when every run did.
    cells: Vec<(f32, f32, bool)>,
}

impl Case {
    /// The class of each point of the cloud that the case wrote as `file`, in
    /// file order: kept for the stages whose classes have a tolerance.
    pub fn classes(&self, file: &str) -> Vec<u8> {
        let classes = fs::read(self.dir.join(format!("{file}.classes.u8"))).unwrap();
        let values: Vec<i64> = classes.iter().map(|&c| i64::from(c)).collect();
        let expected = &self.summary(file)["points"]["attributes"]["Classification"];
        let differences = Digest::of_integers(&values).differences(expected, file);
        assert_eq!(differences, Vec::<String>::new());
        classes
    }

    /// The ranges of the raster that the case wrote as `file`, whose cells
    /// must be kept.
    pub fn ranges(&self, file: &str) -> Ranges {
        let header = self.summary(file);
        let side = |key: &str| header[key].as_u64().unwrap() as usize;
        let (width, cells) = (side("width"), side("width") * side("height"));
        let name = header["cells"]
            .as_str()
            .unwrap_or_else(|| panic!("{file} has no cells"));
        let listed = format!("{file}.ranges.json");
        for name in [name, &format!("{file}.json"), &listed] {
            // No other run gives these files, so nothing else would tell.
            if let Some(sha256) = self.sha256[name].as_str() {
                let bytes = fs::read(self.dir.join(name)).unwrap();
                let found = sha256::hex(&sha256::sha256(&bytes));
                assert_eq!(found, sha256, "{}/{name} was changed", self.id);
            }
        }
        let first = fs::read(self.dir.join(name)).unwrap();
        let first: Vec<f32> = first
            .as_chunks()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        let bands = header["bands"].as_array().unwrap();
        assert_eq!(first.len(), cells * bands.len(), "{file}");
        let listed = self.dir.join(listed);
        let listed = listed.exists().then(|| json(&listed));
        let bands = bands.iter().zip(first.chunks(cells)).enumerate();
        let bands = bands.map(|(k, (band, first))| {
            let nodata = band["nodata"].as_f64().unwrap() as f32;
            let one = |&v: &f32| match v == nodata {
                true => (f32::INFINITY, f32::NEG_INFINITY, true),
                false => (v, v, false),
            };
            let mut range: Vec<_> = first.iter().map(one).collect();
            for cell in listed
                .iter()
                .flat_map(|l| l["bands"][k]["cells"].as_array().unwrap())
            {
                let at = |i: usize| cell[i].as_u64().unwrap() as usize;
                let value = |i: usize| cell[i].as_f64().unwrap() as f32;
                range[at(0) * width + at(1)] = (value(2), value(3), at(4) > 0);
            }
            RangeBand {
                nodata,
                cells: range,
            }
        });
        Ranges {
            cells,
            runs: listed.as_ref().map_or(1, |l| l["runs"].as_u64().unwrap()),
            two_values: listed
                .as_ref()
                .is_some_and(|l| l["two_values"].as_bool().unwrap()),
            bands: bands.collect(),
        }
    }
}

impl Ranges {
    /// How many cells of a band, rows from the north, lie outside the range
    /// widened by `step` to either side, or are empty where no run left them
    /// empty, or not where every run did. With `two_values` those between the
    /// ends of their range, further than `step` from both, count too.
    pub fn outside(&self, band: usize, found: &[f32], step: f64) -> usize {
        let band = &self.bands[band];
        assert_eq!(found.len(), self.cells);
        let inside = |(v, range): &(&f32, &(f32, f32, bool))| {
            let (low, high, empty) = **range;
            let (v, low, high) = (f64::from(**v), f64::from(low), f64::from(high));
            if v == f64::from(band.nodata) {
                return empty;
            }
            let between = v > low + step && v < high - step;
            (low - step..=high + step).contains(&v) && !(self.two_values && between)
        };
        let pairs = found.iter().zip(&band.cells);
        self.cells - pairs.filter(inside).count()
    }
}

/// The per-attribute summary of tests/golden/README.md ("Point clouds"):
/// sums, extremes and digests of the values in file order and sorted.
#[derive(Clone, Debug, PartialEq)]
pub struct Digest {
    /// `stored` for integers, `value` for `f64` values.
    pub kind: &'static str,
    /// The sum, exact, of integers; `None` for `f64` values, which a test
    /// compares through their digests.
    pub sum: Option<i128>,
    /// The smallest value, as JSON.
    pub min: Value,
    /// The largest value, as JSON.
    pub max: Value,
    /// SHA-256 of the values in file order, each a little-endian `i64` or
    /// `f64`.
    pub sha256: String,
    /// The same over the values sorted: numerically for integers, by IEEE
    /// 754 total order for `f64` values.
    pub sha256_sorted: String,
}

impl Digest {
    /// The digest of integers.
    pub fn of_integers(values: &[i64]) -> Self {
        let bytes = |v: &[i64]| -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() };
        let mut sorted = values.to_vec();
        sorted.sort_unstable();
        Self {
            kind: "stored",
            sum: Some(values.iter().map(|&v| i128::from(v)).sum()),
            min: values.iter().min().map_or(Value::Null, |&v| v.into()),
            max: values.iter().max().map_or(Value::Null, |&v| v.into()),
            sha256: sha256::hex(&sha256::sha256(&bytes(values))),
            sha256_sorted: sha256::hex(&sha256::sha256(&bytes(&sorted))),
        }
    }

    /// The digest of `f64` values.
    pub fn of_floats(values: &[f64]) -> Self {
        let bytes = |v: &[f64]| -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() };
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        let number = |v: Option<&f64>| {
            v.and_then(|&v| serde_json::Number::from_f64(v))
                .map_or(Value::Null, Value::Number)
        };
        Self {
            kind: "value",
            sum: None,
            min: number(sorted.first()),
            max: number(sorted.last()),
            sha256: sha256::hex(&sha256::sha256(&bytes(values))),
            sha256_sorted: sha256::hex(&sha256::sha256(&bytes(&sorted))),
        }
    }

    /// The differences with the summary `expected` of a golden file, named
    /// by `what`: empty when they agree. The kind, when the summary gives
    /// one, must agree; integer sums and extremes compare exactly, the
    /// extremes of `f64` values as numbers.
    pub fn differences(&self, expected: &Value, what: &str) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(kind) = expected["kind"].as_str()
            && kind != self.kind
        {
            out.push(format!("{what}: kind {} where {kind} expected", self.kind));
            return out;
        }
        if let Some(sum) = self.sum
            && expected["sum"].as_i64().map(i128::from) != Some(sum)
            && expected["sum"].as_u64().map(i128::from) != Some(sum)
        {
            out.push(format!(
                "{what}: sum {sum} where {} expected",
                expected["sum"]
            ));
        }
        let same = |a: &Value, b: &Value| match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) if a.is_f64() || b.is_f64() => x == y,
            _ => a == b,
        };
        for (key, value) in [("min", &self.min), ("max", &self.max)] {
            if !same(value, &expected[key]) {
                out.push(format!(
                    "{what}: {key} {value} where {} expected",
                    expected[key]
                ));
            }
        }
        for (key, value) in [
            ("sha256", &self.sha256),
            ("sha256_sorted", &self.sha256_sorted),
        ] {
            if expected[key].as_str() != Some(value.as_str()) {
                out.push(format!("{what}: {key} differs"));
            }
        }
        out
    }
}

/// The values of an attribute of a cloud as golden summaries give them: the
/// stored integers, a flag as 0 or 1, a GPS time or a float as `f64`.
/// `None` when the cloud does not have the attribute, or when it holds
/// opaque bytes.
pub fn attribute_values(cloud: &PointCloud, name: &str) -> Option<Result<Vec<i64>, Vec<f64>>> {
    match cloud.schema().find(name)? {
        AttributeId::Flag(flag) => Some(Ok(flag_values(cloud, flag))),
        AttributeId::Column(i) => {
            let wide = |v: &[u64]| v.iter().map(|&x| i64::try_from(x).ok()).collect();
            Some(match cloud.columns()[i].values() {
                Values::U8(v) => Ok(v.iter().map(|&x| i64::from(x)).collect()),
                Values::I8(v) => Ok(v.iter().map(|&x| i64::from(x)).collect()),
                Values::U16(v) => Ok(v.iter().map(|&x| i64::from(x)).collect()),
                Values::I16(v) => Ok(v.iter().map(|&x| i64::from(x)).collect()),
                Values::U32(v) => Ok(v.iter().map(|&x| i64::from(x)).collect()),
                Values::I32(v) => Ok(v.iter().map(|&x| i64::from(x)).collect()),
                Values::I64(v) => Ok(v.to_vec()),
                Values::U64(v) => match wide(v) {
                    Some(values) => Ok(values),
                    None => Err(v.iter().map(|&x| x as f64).collect()),
                },
                Values::F32(v) => Err(v.iter().map(|&x| f64::from(x)).collect()),
                Values::F64(v) => Err(v.to_vec()),
                Values::Bytes { .. } => return None,
            })
        }
    }
}

/// The values of a flag, 0 or 1.
pub fn flag_values(cloud: &PointCloud, flag: Flag) -> Vec<i64> {
    cloud
        .flags()
        .iter()
        .map(|&f| i64::from(flag.is_set(f)))
        .collect()
}

/// The values of an attribute as `offset + scale × stored` in `f64` (DM-2,
/// DM-3), the form of the `value` kind of `tests/golden/inputs`.
pub fn attribute_floats(cloud: &PointCloud, name: &str) -> Option<Vec<f64>> {
    let id = cloud.schema().find(name)?;
    let mut out = vec![0.0; cloud.len()];
    cloud.read_f64(id, 0, &mut out).ok()?;
    Some(out)
}

/// The bounds `[xmin, ymin, zmin, xmax, ymax, zmax]` of the points of a
/// cloud, `offset + scale × stored` of the extreme stored integers, as the
/// golden files compute them.
pub fn bounds(cloud: &PointCloud) -> Option<[f64; 6]> {
    let [x, y, z] = cloud.schema().coordinates();
    let axes = [cloud.x(), cloud.y(), cloud.z()];
    let mut out = [0.0; 6];
    for (i, (axis, scaling)) in axes.iter().zip([x, y, z]).enumerate() {
        out[i] = scaling.coordinate(*axis.iter().min()?);
        out[i + 3] = scaling.coordinate(*axis.iter().max()?);
    }
    Some(out)
}

/// A record as golden summaries list it: user ID and description up to
/// their first NUL, record ID, length and the SHA-256 of the payload, which
/// must have been read.
pub fn record_entry(record: &Record) -> (String, u16, u64, String) {
    let payload = record
        .payload
        .bytes()
        .expect("the payload of the record was read");
    (
        String::from_utf8_lossy(record.user()).into_owned(),
        record.record_id,
        record.payload.len(),
        sha256::hex(&sha256::sha256(payload)),
    )
}
