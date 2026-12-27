//! The bodies of the fuzz targets of filters and of metrics (QR-8, FX-1 to
//! FX-12, FX-16): the texts of a pipeline, one a line, through the public
//! interface of `lasrust-algo`.
//!
//! The property is that nothing panics, hangs or allocates out of
//! proportion to the input; that an error is one short line; that what is
//! read, written back as text, reads the same; and that a filter keeps, and
//! a metric gives, on whole columns what the texts of the input say of each
//! point. That is worked out here from the input itself, one point at a time
//! and with nothing of `lasrust-algo`: how conditions, flags and names are cut,
//! which attribute an alias names, how flags combine, and what each keeps
//! ([`kept_by`], [`given_by`]). Two readings of one text that agree are not
//! the reference; the golden files are (`crates/lasrust-engine/tests/points`).
//! Inputs longer than [`COMPARED`] are not compared, for time.
//!
//! This file is the body of the targets `filter_parse` and `metric_parse` of
//! the fuzz package, and it is compiled into the tests of `lasrust-algo` on
//! stable as well (`crates/lasrust-algo/tests/hostile.rs`). It uses nothing but
//! the public interface of `lasrust-algo` and `lasrust-core`, and `budget.rs`.

use std::sync::OnceLock;

use lasrust_algo::{Error, Mask, MetricSet, ReaderFilter, Sample, StageFilter};
use lasrust_core::attribute::{Attribute, Scaling, StorageType, canonical};
use lasrust_core::flags::Flag;
use lasrust_core::{NODATA, PointCloud, Schema};

use super::budget::{Budget, Meter};

// The budgets of memory, per byte of input, over the most that was measured
// on inputs made to cost the most (`fuzz/seeds.py` keeps the worst) and on
// what libFuzzer made of them (docs/spec.md, appendix C).

/// Of parsing a filter. The most measured is 48.3: conditions of three
/// letters, one more than a power of two, each 64 bytes and its name in a
/// list that doubles as it grows (`budget_filter_conditions.txt`).
const FILTER: Budget = Budget::new(64).with_fixed(16 << 10);

/// Of parsing metrics. The most measured is 52.4, on 164 bytes, and 47 on
/// longer inputs: metrics of attributes of one letter or two, all different,
/// each with a list of its own (`budget_metric_attributes.txt`).
const METRICS: Budget = Budget::new(64).with_fixed(16 << 10);

/// Of anything else, on the few points of [`cloud`]: names, results, texts.
/// The most measured is 38, the names of the attributes of conditions, all
/// different, on 131 bytes; evaluating holds a few kilobytes and 5 a metric.
const REST: Budget = Budget::new(64).with_fixed(16 << 10);

/// The longest input whose results are compared with those worked out here.
const COMPARED: usize = 4 << 10;

/// The points that filters and metrics are evaluated on: two words of a mask
/// and a little.
const POINTS: usize = 130;

/// Points with attributes of several types and scales, values that are equal,
/// negative, or not numbers.
fn cloud() -> &'static PointCloud {
    static CLOUD: OnceLock<PointCloud> = OnceLock::new();
    CLOUD.get_or_init(|| {
        let scaling = |s, o| Scaling::new(s, o).expect("a scaling");
        let mut schema = Schema::new(
            scaling(0.01, 500_000.0),
            scaling(0.01, 4_400_000.0),
            scaling(0.01, 0.0),
        );
        let float = |name: &'static str| {
            Attribute::new(name, StorageType::F64, Scaling::IDENTITY, "a float")
        };
        for attribute in [
            canonical::INTENSITY,
            canonical::RETURN_NUMBER,
            canonical::NUMBER_OF_RETURNS,
            canonical::CLASSIFICATION,
            canonical::SCAN_ANGLE,
            canonical::POINT_SOURCE_ID,
            float("t_x"),
        ] {
            schema.push(attribute).expect("a new name");
        }
        for flag in Flag::ALL {
            schema.add_flag(flag).expect("a new name");
        }
        // A sequence without pattern, of few values, so that the numbers of an
        // input often are at the bound of what a point holds.
        let n = |i: usize, most: usize| (i * 7919 + 13) % most;
        let all = 0..POINTS;
        let i32s = |of: &dyn Fn(usize) -> i32| all.clone().map(of).collect::<Vec<_>>();
        let u16s = |of: &dyn Fn(usize) -> u16| all.clone().map(of).collect::<Vec<_>>();
        let u8s = |of: &dyn Fn(usize) -> u8| all.clone().map(of).collect::<Vec<_>>();
        let columns = vec![
            i32s(&|i| 100 * n(i, 50) as i32).into(),
            i32s(&|i| 100 * n(i, 7) as i32).into(),
            // -2 to 7.5 by halves.
            i32s(&|i| 50 * n(i, 20) as i32 - 200).into(),
            u16s(&|i| if i % 5 == 0 { 65_535 } else { n(i, 12) as u16 }).into(),
            u8s(&|i| n(i, 6) as u8).into(),
            u8s(&|i| n(i, 5) as u8).into(),
            u8s(&|i| if i % 7 == 0 { 40 } else { n(i, 9) as u8 }).into(),
            // -3 to 3 degrees by halves, and the angles of one step to 11.
            all.clone()
                .map(|i| {
                    if i % 3 == 0 {
                        n(i / 3, 12) as i16
                    } else {
                        83 * (n(i, 13) as i16 - 6)
                    }
                })
                .collect::<Vec<i16>>()
                .into(),
            u16s(&|i| n(i, 4) as u16).into(),
            all.clone()
                .map(|i| {
                    if i % 9 == 0 {
                        f64::NAN
                    } else {
                        n(i, 10) as f64 - 4.5
                    }
                })
                .collect::<Vec<_>>()
                .into(),
        ];
        let flags = all.map(|i| n(i, 256) as u8).collect();
        PointCloud::from_columns(schema, columns, flags).expect("a cloud")
    })
}

/// The canonical attribute that lasR gives an alias to (appendix A), for the
/// attributes of [`cloud`]; the others are not there under any name.
fn attribute(name: &str) -> &str {
    match name {
        "x" => "X",
        "y" => "Y",
        "z" => "Z",
        "i" | "intensity" => "Intensity",
        "r" | "return" | "Return" | "return_number" => "ReturnNumber",
        "n" | "NumberReturns" | "numberofreturns" => "NumberOfReturns",
        "c" | "class" | "classification" => "Classification",
        "s" | "synthetic" | "Synthetic_flag" => "Synthetic",
        "k" | "keypoint" | "Keypoint_flag" => "Keypoint",
        "w" | "Withheld_flag" => "Withheld",
        "o" | "overlap" | "Overlap_flag" => "Overlap",
        "p" | "psid" | "point_source" | "point_source_id" | "pointsourceid" => "PointSourceID",
        "e" | "edgeofflightline" => "EdgeOfFlightline",
        "d" | "scandirectionflag" => "ScanDirectionFlag",
        "a" | "angle" | "Angle" | "ScanAngleRank" | "scananglerank" | "scan_angle" => "ScanAngle",
        other => other,
    }
}

/// The values of an attribute as an input names it, `|name|` or `name`: 0
/// everywhere for one that is not there.
fn values(operand: &str) -> Vec<f64> {
    let is_absolute = operand.len() > 1 && operand.starts_with('|') && operand.ends_with('|');
    let name = if is_absolute {
        &operand[1..operand.len() - 1]
    } else {
        operand
    };
    let mut values = vec![0.0; POINTS];
    if let Some(id) = cloud().schema().find(attribute(name)) {
        cloud().read_f64(id, 0, &mut values).expect("a number");
    }
    if is_absolute {
        values.iter_mut().for_each(|v| *v = v.abs());
    }
    values
}

/// An error is one short line, whatever the text.
fn check(error: &Error) {
    let text = error.to_string();
    assert!(!text.contains(char::is_control), "{text:?}");
    assert!(
        text.chars().count() < 400,
        "an error that quotes the input: {text}"
    );
}

/// Reads `data` as the texts of a filter, one a line, of the reader and of
/// another stage. Returns whether the reader takes it.
pub fn filter(data: &[u8], meter: Meter) -> bool {
    let Ok(text) = std::str::from_utf8(data) else {
        return false;
    };
    cloud();
    let len = data.len();
    let texts: Vec<&str> = text.split('\n').collect();
    let stage = FILTER.run(meter, "the filter of a stage", len, || {
        StageFilter::parse(&texts)
    });
    let reader = FILTER.run(meter, "the filter of the reader", len, || {
        ReaderFilter::parse(&texts)
    });
    let reader = match reader {
        Ok(reader) => reader,
        Err(error) => {
            check(&error);
            assert!(stage.is_err(), "a stage takes what the reader does not");
            return false;
        }
    };
    // The points are records from here on of their source.
    let first = len as u64 % 7;
    let masks = REST.run(meter, "evaluating", len, || {
        let mut mask = reader.evaluate(cloud(), first);
        let before = mask.clone();
        reader.start_head().take(&mut mask);
        (before, mask)
    });
    REST.run(meter, "the attributes", len, || {
        let attributes = reader.attributes();
        let unread = reader.unread(cloud().schema());
        assert!(unread.len() <= attributes.len());
    });
    let head = reader.head().map_or(usize::MAX, |n| {
        usize::try_from(n.get()).unwrap_or(usize::MAX)
    });
    assert!(masks.1.iter().eq(masks.0.iter().take(head)), "head n");

    if len <= COMPARED {
        let expected = kept_by(&texts, first);
        assert_eq!(
            masks.0,
            Mask::from_fn(POINTS, |i| expected[i]),
            "the points kept"
        );
    }

    let texts = reader.texts();
    assert_eq!(
        ReaderFilter::parse(&texts).as_ref(),
        Ok(&reader),
        "{texts:?}"
    );
    if let Ok(stage) = &stage {
        assert_eq!(stage.texts(), texts);
        assert_eq!(stage.evaluate(cloud()), masks.0);
    }
    true
}

/// The points that the texts of a filter keep, `head n` left out. The product
/// takes the texts: what is wrong in them is not looked for.
fn kept_by(texts: &[&str], first: u64) -> [bool; POINTS] {
    let mut kept = [true; POINTS];
    let mut and = |keep: &dyn Fn(usize) -> bool| {
        for (i, kept) in kept.iter_mut().enumerate() {
            *kept &= keep(i);
        }
    };
    // Each flag with its arguments, those of all the texts one after another.
    let mut flags: Vec<(&str, Vec<&str>)> = Vec::new();
    for text in texts {
        let mut words = text.split_ascii_whitespace();
        match words.next() {
            None | Some("head") => {}
            Some(word) if is_flag(word) => {
                for word in text.split_ascii_whitespace() {
                    if is_flag(word) {
                        flags.push((word, Vec::new()));
                    } else {
                        flags.last_mut().expect("a flag").1.push(word);
                    }
                }
            }
            Some(_) => {
                let met = meets(text);
                and(&|i| met[i]);
            }
        }
    }
    flags.retain(|(flag, _)| *flag != "-depth");
    // One of these after another of the same adds to it.
    let mut joined: Vec<(&str, Vec<&str>)> = Vec::new();
    for (flag, arguments) in flags {
        match joined.last_mut() {
            Some((last, all))
                if *last == flag && ["-keep_class", "-keep_return"].contains(&flag) =>
            {
                all.extend(arguments);
            }
            _ => joined.push((flag, arguments)),
        }
    }
    for (flag, arguments) in joined {
        let numbers: Vec<f64> = arguments.iter().map(|n| number(n)).collect();
        let is_one_of = |name: &str| {
            let values = values(name);
            values
                .iter()
                .map(|v| numbers.contains(v))
                .collect::<Vec<_>>()
        };
        let value = |name: &str| values(name);
        match flag {
            "-keep_first" => {
                let r = value("ReturnNumber");
                and(&|i| r[i] == 0.0 || r[i] == 1.0);
            }
            "-keep_last" => {
                let (r, n) = (value("ReturnNumber"), value("NumberOfReturns"));
                and(&|i| n[i] <= r[i]);
            }
            "-keep_single" => {
                let n = value("NumberOfReturns");
                and(&|i| n[i] == 1.0);
            }
            "-keep_class" | "-keep_return" | "-keep_point_source" | "-drop_class"
            | "-drop_return" | "-drop_point_source" => {
                let found = is_one_of(match &flag[5..] {
                    "_class" => "Classification",
                    "_return" => "ReturnNumber",
                    _ => "PointSourceID",
                });
                and(&|i| found[i] == flag.starts_with("-keep"));
            }
            "-keep_z" => {
                let z = value("Z");
                and(&|i| numbers[0] <= z[i] && z[i] < numbers[1]);
            }
            "-drop_z_below" => {
                let z = value("Z");
                and(&|i| numbers[0] <= z[i]);
            }
            "-drop_z_above" => {
                let z = value("Z");
                and(&|i| numbers[0] > z[i]);
            }
            "-drop_withheld" | "-drop_overlap" => {
                let is_withheld = flag == "-drop_withheld";
                let set = value(if is_withheld { "Withheld" } else { "Overlap" });
                and(&|i| set[i] == 0.0);
            }
            "-keep_scan_angle" => {
                let angle = value("ScanAngle");
                let bounds: Vec<f32> = arguments.iter().map(|n| n.parse().expect("f32")).collect();
                let (low, high) = (bounds[0].min(bounds[1]), bounds[0].max(bounds[1]));
                and(&|i| {
                    let steps = (angle[i] / 0.006).round() as f32;
                    (low..=high).contains(&(0.006f32 * steps))
                });
            }
            "-keep_intensity" => {
                let v = value("Intensity");
                and(&|i| numbers[0] <= v[i] && v[i] <= numbers[1]);
            }
            "-keep_intensity_above" => {
                let v = value("Intensity");
                and(&|i| numbers[0] < v[i]);
            }
            "-keep_every_nth" => {
                // Counting, as the flag is worded.
                let nth = numbers[0] as u64;
                let mut count = first % nth;
                let mut every = [false; POINTS];
                for every in &mut every {
                    count += 1;
                    if count == nth {
                        *every = true;
                        count = 0;
                    }
                }
                and(&|i| every[i]);
            }
            other => panic!("the product takes the flag {other}"),
        }
    }
    kept
}

/// Whether a word of a text that the product took is a flag, not a number.
fn is_flag(word: &str) -> bool {
    let letters = word.trim_start_matches('-');
    letters != word
        && letters.starts_with(|c: char| c.is_ascii_alphabetic())
        && !["inf", "infinity"].contains(&&*letters.to_ascii_lowercase())
}

/// A number of an input that the product took.
fn number(text: &str) -> f64 {
    text.parse()
        .unwrap_or_else(|_| panic!("the product takes the number {text}"))
}

/// The points that meet a condition, from its text.
fn meets(condition: &str) -> Vec<bool> {
    // In the order of FX-1.
    let operators = [
        "%between%",
        "%outside%",
        "%in%",
        "%out%",
        "==",
        "!=",
        ">=",
        "<=",
        ">",
        "<",
    ];
    let (at, operator) = operators
        .iter()
        .find_map(|op| Some((condition.find(op)?, *op)))
        .expect("an operator");
    let numbers: Vec<f64> = condition[at + operator.len()..]
        .split_ascii_whitespace()
        .map(number)
        .collect();
    let smallest = numbers.iter().copied().fold(f64::INFINITY, f64::min);
    let largest = numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let is_met = |v: f64| match operator {
        "%between%" => smallest <= v && v < largest,
        "%outside%" => v < smallest || v > largest,
        "%in%" | "==" => numbers.contains(&v),
        "%out%" | "!=" => !numbers.contains(&v),
        ">=" => smallest <= v,
        "<=" => v <= smallest,
        ">" => smallest < v,
        _ => v < smallest,
    };
    values(condition[..at].trim_ascii())
        .into_iter()
        .map(|v| !v.is_nan() && is_met(v))
        .collect()
}

/// Reads `data` as names of metrics, one a line. Returns whether all are
/// metrics.
pub fn metrics(data: &[u8], meter: Meter) -> bool {
    let Ok(text) = std::str::from_utf8(data) else {
        return false;
    };
    cloud();
    let len = data.len();
    let names: Vec<&str> = text.split('\n').collect();
    let set = METRICS.run(meter, "the metrics", len, || MetricSet::parse(&names));
    let set = match set {
        Ok(set) => set,
        Err(error) => {
            check(&error);
            assert!(
                !names.iter().all(|name| is_metric(name)),
                "refused: {error}"
            );
            return false;
        }
    };
    assert_eq!(set.metrics().len(), names.len());
    let mask = Mask::from_fn(POINTS, |i| i % 3 != 0);
    let results = REST.run(meter, "evaluating", len, || {
        set.evaluate(cloud(), &mask, &mut Sample::new())
    });
    REST.run(meter, "the attributes", len, || {
        let attributes = set.attributes();
        let unread = set.unread(cloud().schema());
        assert!(unread.len() <= attributes.len());
    });
    let shown: Vec<String> = set.metrics().iter().map(ToString::to_string).collect();
    assert_eq!(MetricSet::parse(&shown).as_ref(), Ok(&set), "{shown:?}");
    // The first ones alone: the target is to parse many inputs.
    let compared = if len <= COMPARED { 20 } else { 0 };
    for (name, result) in names.iter().zip(&results).take(compared) {
        let found = result.expect("there are points");
        let expected = given_by(name, |i| i % 3 != 0);
        let near = (found - expected).abs() <= 1e-3 * expected.abs().max(1e-3);
        assert!(
            near || found == expected || (found.is_nan() && expected.is_nan()),
            "{name}: {found} for {expected}"
        );
    }
    let nothing = Mask::from_fn(POINTS, |_| false);
    let empty = set.evaluate(cloud(), &nothing, &mut Sample::new());
    assert!(empty.iter().all(|v| v.is_none_or(|v| v == 0.0)));
    true
}

/// Whether a name is that of a metric beyond doubt: an attribute of letters
/// and underscores, or none, and a function, whose number is of digits. The
/// product must take it.
fn is_metric(name: &str) -> bool {
    let (attribute, function) = match name.rfind('_') {
        Some(at) => (&name[..at], &name[at + 1..]),
        None => ("Z", name),
    };
    let functions = [
        "max", "min", "mean", "median", "sd", "cv", "sum", "count", "mode", "skew", "kurt",
    ];
    let is_number =
        |text: &str| (1..5).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    let percent = function.strip_prefix('p').filter(|p| is_number(p));
    attribute.starts_with(|c: char| c.is_ascii_alphabetic())
        && attribute
            .bytes()
            .all(|b| b == b'_' || b.is_ascii_alphanumeric())
        && (functions.contains(&function)
            || function.strip_prefix("above").is_some_and(is_number)
            || percent.is_some_and(|p| number(p) <= 100.0))
}

/// What a metric gives for some of the points, from its name.
fn given_by(name: &str, is_kept: impl Fn(usize) -> bool) -> f32 {
    // The attribute is all that stands before the last underscore.
    let (operand, function) = match name.rfind('_') {
        Some(at) => (&name[..at], &name[at + 1..]),
        None => ("Z", name),
    };
    let values: Vec<f64> = (0..POINTS)
        .zip(values(operand))
        .filter_map(|(i, v)| is_kept(i).then_some(v))
        .collect();
    expected(function, &values)
}

/// A function of values, from its definition in FX-11.
fn expected(function: &str, values: &[f64]) -> f32 {
    let n = values.len() as f64;
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| !v.is_nan()).collect();
    sorted.sort_by(f64::total_cmp);
    let whole = sorted.len() == values.len();
    let mean = values.iter().sum::<f64>() / n;
    let moment = |k| values.iter().map(|v| (v - mean).powi(k)).sum::<f64>() / n;
    let sd = (moment(2) * n / (n - 1.0)).sqrt();
    let rank = |p: f64| {
        let r = p / 100.0 * (n - 1.0);
        let at = |r: f64| sorted[r as usize];
        at(r.floor()) + (at(r.ceil()) - at(r.floor())) * r.fract()
    };
    let equal = whole && sorted[0] == sorted[sorted.len() - 1];
    let value = match function {
        "max" => sorted[sorted.len() - 1],
        "min" => sorted[0],
        "mean" => mean,
        "sum" => mean * n,
        "count" => n,
        "sd" => sd,
        "cv" if mean as f32 == 0.0 => return NODATA,
        "cv" => sd / mean,
        "skew" | "kurt" if equal => return NODATA,
        "skew" => moment(3) / moment(2).powf(1.5),
        "kurt" => moment(4) / moment(2).powi(2),
        "mode" => {
            let count = |v: f64| sorted.iter().filter(|&&x| x == v).count();
            let most = sorted.iter().map(|&v| count(v)).max().expect("a value");
            let first = sorted.iter().find(|&&v| count(v) == most);
            *first.expect("a value")
        }
        _ if function.starts_with("above") => {
            let limit: f32 = function[5..].parse().expect("a number");
            values.iter().filter(|&&v| v > f64::from(limit)).count() as f64 / n
        }
        "median" if whole => rank(50.0),
        _ if whole => rank(function[1..].parse().expect("a number")),
        _ => f64::NAN,
    };
    value as f32
}
