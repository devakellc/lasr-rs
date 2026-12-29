//! The result of a run as JSON (EN-9): the array that lasR's
//! `Engine::to_json` returns, one element for each stage that returns
//! something, in pipeline order.
//!
//! The shapes are those of `LASRsummary::to_json`
//! (`src/LASRstages/summary.cpp`) and `StageWriter::to_json`
//! (`src/LASRcore/Stage.cpp`) of lasR at `c16f7aa9` (GPL-3.0, THIRD_PARTY.md).

use std::collections::BTreeMap;

use serde_json::Value;

/// What one stage returns.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum StageResult {
    /// Of `summarise`.
    Summary(Summary),
    /// Of `write_las`: the files written, in chunk order.
    WriteLas(Vec<String>),
    /// Of `rasterize`: the files written, in chunk order, or the VRT alone.
    Rasterize(Vec<String>),
    /// Of `region_growing`: as `rasterize`.
    RegionGrowing(Vec<String>),
    /// Of `random_walker`: as `rasterize`.
    RandomWalker(Vec<String>),
    /// Of a stage that writes vector files: these, in chunk order.
    Vectors {
        /// The key of the result, the
        /// [`result_key`](crate::describe::Description::result_key) of the stage.
        key: &'static str,
        /// The files written.
        files: Vec<String>,
    },
    /// Of `spikefree`, likewise.
    Spikefree(Vec<String>),
    /// Of `focal`, likewise.
    Focal(Vec<String>),
    /// Of `pit_fill`, likewise.
    PitFill(Vec<String>),
    /// Of `write_cog`: the file, or none when it was not written.
    WriteCog(Vec<String>),
    /// Of `write_vpc`: the file.
    WriteVpc(Vec<String>),
    /// Of `callback`: `null`, in whose place the program that has the run puts what it made
    /// of the points.
    Callback,
    /// Of `load_matrix`: its four rows.
    Matrix([[f64; 4]; 4]),
}

impl StageResult {
    /// The files that it lists; `None` when it is no list of files.
    pub(crate) fn files_mut(&mut self) -> Option<&mut Vec<String>> {
        match self {
            Self::WriteLas(files)
            | Self::Rasterize(files)
            | Self::RegionGrowing(files)
            | Self::RandomWalker(files)
            | Self::Vectors { files, .. }
            | Self::Spikefree(files)
            | Self::Focal(files)
            | Self::PitFill(files)
            | Self::WriteCog(files)
            | Self::WriteVpc(files) => Some(files),
            Self::Summary(_) | Self::Callback | Self::Matrix(_) => None,
        }
    }
}

/// The result of `summarise` (ST-3), but for what is computed from the rest:
/// the densities.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    /// The number of points.
    pub npoints: u64,
    /// Those of a pulse with one return.
    pub nsingle: u64,
    /// Those flagged withheld.
    pub nwithheld: u64,
    /// Those flagged synthetic.
    pub nsynthetic: u64,
    /// The points of each return number that has some. A stage may have given
    /// the attribute a type that holds more than a file does.
    pub npoints_per_return: BTreeMap<i64, u64>,
    /// The points of each class that has some.
    pub npoints_per_class: BTreeMap<i64, u64>,
    /// The points of each bin of Z that holds some, by the index of the bin.
    pub z_histogram: BTreeMap<i64, u64>,
    /// The points of each bin of the intensity that holds some.
    pub i_histogram: BTreeMap<i64, u64>,
    /// The WKT of the CRS, empty when none is known.
    pub wkt: String,
    /// The EPSG code of the CRS, 0 for none.
    pub epsg: u32,
    /// The area of the core regions of the chunks processed.
    pub area: f64,
    /// The values of each metric, by its name as the pipeline writes it, one
    /// for each chunk whose area counts, `None` for a chunk that gives none.
    /// Each metric of the stage must be there, once, with an empty array when
    /// no chunk counts (V148). Empty for a `summarise` without metrics.
    pub metrics: BTreeMap<String, Vec<Option<f32>>>,
}

impl Summary {
    /// The points over the area, 0 without area.
    pub fn density(&self) -> f64 {
        self.per_area(self.npoints)
    }

    /// The first returns over the area, 0 without area.
    pub fn pulse_density(&self) -> f64 {
        self.per_area(self.npoints_per_return.get(&1).copied().unwrap_or(0))
    }

    fn per_area(&self, count: u64) -> f64 {
        if self.area > 0.0 {
            count as f64 / self.area
        } else {
            0.0
        }
    }

    fn json(&self) -> Value {
        // Pairs, since the keys of a JSON object are strings.
        let pairs = |counts: &BTreeMap<i64, u64>| -> Value {
            counts
                .iter()
                .map(|(&key, &count)| Value::from(vec![Value::from(key), count.into()]))
                .collect()
        };
        let bins = |counts: &BTreeMap<i64, u64>| -> Value {
            counts
                .iter()
                .map(|(&bin, &count)| object([("bin", bin.into()), ("count", count.into())]))
                .collect()
        };
        let mut summary = object([
            ("area", self.area.into()),
            (
                "crs",
                object([
                    ("epsg", self.epsg.into()),
                    ("wkt", self.wkt.as_str().into()),
                ]),
            ),
            ("density", self.density().into()),
            ("i_histogram", bins(&self.i_histogram)),
            ("npoints", self.npoints.into()),
            ("npoints_per_class", pairs(&self.npoints_per_class)),
            ("npoints_per_return", pairs(&self.npoints_per_return)),
            ("nsingle", self.nsingle.into()),
            ("nsynthetic", self.nsynthetic.into()),
            ("nwithheld", self.nwithheld.into()),
            ("pulse_density", self.pulse_density().into()),
            ("z_histogram", bins(&self.z_histogram)),
        ]);
        if !self.metrics.is_empty() {
            // The `f64` of the same value (FX-12).
            let values = |values: &Vec<Option<f32>>| -> Value {
                values.iter().map(|v| v.map(f64::from)).collect()
            };
            let metrics = self.metrics.iter();
            summary["metrics"] = object(metrics.map(|(name, v)| (name.as_str(), values(v))));
        }
        summary
    }
}

fn object<'a>(members: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
    let owned = |(key, value): (&str, Value)| (key.to_owned(), value);
    Value::Object(members.into_iter().map(owned).collect())
}

/// Writes the result of a run, given what its stages return in pipeline
/// order. A stage that wrote no file returns nothing, and has no element.
///
/// The text is the one that lasR's result has in the golden files: the keys
/// in order, two spaces for each level, numbers as FX-12 says, a line end at
/// the end. A number that is not finite is `null`.
pub fn to_json(results: &[StageResult]) -> String {
    let mut elements = Vec::with_capacity(results.len());
    for result in results {
        let (key, value) = match result {
            StageResult::Summary(summary) => ("summary", summary.json()),
            StageResult::WriteLas(files) => ("write_las", files.as_slice().into()),
            StageResult::Rasterize(files) => ("rasterize", files.as_slice().into()),
            StageResult::RegionGrowing(files) => ("region_growing", files.as_slice().into()),
            StageResult::RandomWalker(files) => ("random_walker", files.as_slice().into()),
            StageResult::Vectors { key, files } => (*key, files.as_slice().into()),
            StageResult::Spikefree(files) => ("spikefree", files.as_slice().into()),
            StageResult::Focal(files) => ("focal", files.as_slice().into()),
            StageResult::PitFill(files) => ("pit_fill", files.as_slice().into()),
            StageResult::WriteCog(files) => ("write_cog", files.as_slice().into()),
            StageResult::WriteVpc(files) => ("write_vpc", files.as_slice().into()),
            StageResult::Callback => ("callback", Value::Null),
            StageResult::Matrix(rows) => {
                // Bare, as in lasR (D303).
                elements.push(rows.iter().map(|row| Value::from(row.to_vec())).collect());
                continue;
            }
        };
        if value.as_array().is_none_or(|files| !files.is_empty()) {
            elements.push(object([(key, value)]));
        }
    }
    let mut out = String::new();
    write(&Value::Array(elements), 0, &mut out);
    out.push('\n');
    out
}

/// Writes a value whose first line is already indented by `depth` levels.
/// `serde_json` lays a text out in the same way, but writes numbers its own
/// way.
fn write(value: &Value, depth: usize, out: &mut String) {
    let line = |depth: usize, out: &mut String| {
        out.push('\n');
        out.extend(std::iter::repeat_n("  ", depth));
    };
    match value {
        Value::Array(elements) if !elements.is_empty() => {
            out.push('[');
            for (i, element) in elements.iter().enumerate() {
                out.push_str(if i > 0 { "," } else { "" });
                line(depth + 1, out);
                write(element, depth + 1, out);
            }
            line(depth, out);
            out.push(']');
        }
        Value::Object(members) if !members.is_empty() => {
            out.push('{');
            for (i, (key, value)) in members.iter().enumerate() {
                out.push_str(if i > 0 { "," } else { "" });
                line(depth + 1, out);
                out.push_str(&Value::from(key.as_str()).to_string());
                out.push_str(": ");
                write(value, depth + 1, out);
            }
            line(depth, out);
            out.push('}');
        }
        Value::Number(number) if number.is_f64() => {
            out.push_str(&float(number.as_f64().unwrap_or_default()));
        }
        other => out.push_str(&other.to_string()),
    }
}

/// A number in the shortest form that reads back as the same `f64`: with a
/// fractional part, `143.0`, or, from 1e16 on and under 1e-4, with an
/// exponent of a sign and two digits or more, `1e-05`, as the driver of the
/// reference writes lasR's result (FX-12). Of two such forms equally near,
/// as those of 835.86236572265625 are, it is the one whose last digit is even.
fn float(value: f64) -> String {
    let text = format!("{value:?}");
    let (digits, exponent) = match text.split_once('e') {
        Some((digits, exponent)) => (digits, Some(exponent)),
        None => (text.as_str(), None),
    };
    // The same number of digits, rounded from the exact value, ties to even;
    // the shortest form lies elsewhere only beside a power of two.
    let places = digits.split_once('.').map_or(0, |(_, places)| places.len());
    let Some(exponent) = exponent else {
        let even = format!("{value:.places$}");
        let same = even.parse() == Ok(value);
        return if same { even } else { text };
    };
    let even = format!("{value:.places$e}");
    let digits = match even.split_once('e') {
        Some((digits, same)) if same == exponent && even.parse() == Ok(value) => digits,
        _ => digits,
    };
    match exponent.strip_prefix('-') {
        Some(exponent) => format!("{digits}e-{exponent:0>2}"),
        None => format!("{digits}e+{exponent:0>2}"),
    }
}

#[cfg(test)]
mod tests {
    use super::float;

    /// The texts are those of Python's `repr`, which the driver writes.
    #[test]
    fn numbers_as_the_driver_writes_them() {
        for (value, text) in [
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (143.0, "143.0"),
            (418.459_991_455_078_1, "418.4599914550781"),
            (1e-4, "0.0001"),
            (1e-5, "1e-05"),
            (1.25e-7, "1.25e-07"),
            (9_999_999_999_999_998.0, "9999999999999998.0"),
            (1e16, "1e+16"),
            (-1.5e300, "-1.5e+300"),
            (5e-324, "5e-324"),
            (2.0f64.powi(-1022), "2.2250738585072014e-308"),
            (9_007_199_254_740_993.0, "9007199254740992.0"),
            (2.0f64.powi(-44), "5.684341886080802e-14"),
            // Two shortest forms are equally near: that of the even digit.
            (f64::from(835.862_37_f32), "835.8623657226562"),
            (f64::MAX, "1.7976931348623157e+308"),
        ] {
            assert_eq!(float(value), text);
            assert_eq!(text.parse::<f64>().unwrap().to_bits(), value.to_bits());
        }
    }
}
