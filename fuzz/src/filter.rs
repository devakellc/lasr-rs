//! The bodies of the fuzz targets of filters and of metrics (QR-8, FX-1 to
//! FX-12, FX-16): the texts of a pipeline, one a line, through the public
//! interface of `lasr-algo`.
//!
//! The property is that nothing panics, hangs or allocates out of
//! proportion to the input; that an error is one short line; that what is
//! read, written back as text, reads the same; and that a filter keeps, and
//! a metric gives, on whole columns what the texts say of each point, worked
//! out here one point at a time and otherwise than in the product.
//!
//! This file is the body of the targets `filter_parse` and `metric_parse` of
//! the fuzz package, and it is compiled into the tests of `lasr-algo` on
//! stable as well (`crates/lasr-algo/tests/hostile.rs`). It uses nothing but
//! the public interface of `lasr-algo` and `lasr-core`, and `budget.rs`.

use std::sync::OnceLock;

use lasr_algo::{Error, Mask, MetricSet, ReaderFilter, Sample, StageFilter};
use lasr_core::attribute::{Attribute, Scaling, StorageType, canonical};
use lasr_core::flags::Flag;
use lasr_core::{NODATA, PointCloud, Schema};

use super::budget::{Budget, Meter};

// The budgets of memory, per byte of input, over the most that was measured
// on inputs made to cost the most (`fuzz/seeds.py` keeps the worst) and on
// what libFuzzer made of them (docs/spec.md, appendix C).

/// Of parsing a filter. The most measured is 48.3: conditions of three
/// letters, one more than a power of two, each 64 bytes and its name in a
/// list that doubles as it grows (`budget_filter_conditions.txt`).
const FILTER: Budget = Budget {
    per_byte: 64,
    fixed: 16 << 10,
};

/// Of parsing metrics. The most measured is 52.4, on 164 bytes, and 47 on
/// longer inputs: metrics of attributes of one letter or two, all different,
/// each with a list of its own (`budget_metric_attributes.txt`).
const METRICS: Budget = Budget {
    per_byte: 64,
    fixed: 16 << 10,
};

/// Of anything else, on the few points of [`cloud`]: names, results, texts.
/// The most measured is 38, the names of the attributes of conditions, all
/// different, on 131 bytes; evaluating holds a few kilobytes and 5 a metric.
const REST: Budget = Budget {
    per_byte: 64,
    fixed: 16 << 10,
};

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
        // A sequence without pattern.
        let n = |i: usize, most: usize| (i * 7919 + 13) % most;
        let all = 0..POINTS;
        let columns = vec![
            all.clone()
                .map(|i| n(i, 5000) as i32)
                .collect::<Vec<_>>()
                .into(),
            all.clone()
                .map(|i| n(i, 700) as i32)
                .collect::<Vec<_>>()
                .into(),
            all.clone()
                .map(|i| n(i, 900) as i32 - 100)
                .collect::<Vec<_>>()
                .into(),
            all.clone()
                .map(|i| n(i, 65_536) as u16)
                .collect::<Vec<_>>()
                .into(),
            all.clone()
                .map(|i| n(i, 6) as u8)
                .collect::<Vec<_>>()
                .into(),
            all.clone()
                .map(|i| n(i, 5) as u8)
                .collect::<Vec<_>>()
                .into(),
            all.clone()
                .map(|i| n(i, 41) as u8)
                .collect::<Vec<_>>()
                .into(),
            all.clone()
                .map(|i| n(i, 6000) as i16 - 3000)
                .collect::<Vec<_>>()
                .into(),
            all.clone()
                .map(|i| n(i, 4) as u16)
                .collect::<Vec<_>>()
                .into(),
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

/// The values of an attribute as a text names it, `|name|` or `name`, exact.
fn values(operand: &str) -> Vec<f64> {
    let inner = operand
        .strip_prefix('|')
        .and_then(|inner| inner.strip_suffix('|'));
    let mut values = vec![0.0; POINTS];
    if let Some(id) = cloud().schema().find(inner.unwrap_or(operand)) {
        cloud().read_f64(id, 0, &mut values).expect("a number");
    }
    if inner.is_some() {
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
    let masks = REST.run(meter, "evaluating", len, || {
        let mut mask = reader.evaluate(cloud(), 0);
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
    // The conditions of the text written back, one point at a time.
    let conditions: Vec<_> = texts
        .iter()
        .filter(|t| !t.starts_with('-') && !t.starts_with("head "))
        .collect();
    if reader.is_empty() {
        assert_eq!(masks.0.count(), POINTS);
    } else if stage.is_ok() && conditions.len() <= 20 {
        let mut expected = [true; POINTS];
        for condition in conditions {
            for (kept, keep) in expected.iter_mut().zip(meets(condition)) {
                *kept &= keep;
            }
        }
        assert_eq!(masks.0, Mask::from_fn(POINTS, |i| expected[i]), "{texts:?}");
    }
    true
}

/// The points that meet a condition written as `StageFilter::texts` does.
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
        .split_whitespace()
        .map(|n| n.parse().expect("a number"))
        .collect();
    let name = condition[..at]
        .strip_suffix(' ')
        .unwrap_or(&condition[..at]);
    let first = numbers[0];
    let dropped = |v: f64| match operator {
        "%between%" => v < first || v >= numbers[1],
        "%outside%" => v >= first && v <= numbers[1],
        "%in%" => numbers.iter().all(|&n| n != v),
        "%out%" => numbers.contains(&v),
        "==" => v != first,
        "!=" => v == first,
        ">=" => v < first,
        "<=" => v > first,
        ">" => v <= first,
        _ => v >= first,
    };
    values(name).into_iter().map(|v| !dropped(v)).collect()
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
    for (name, result) in shown.iter().zip(&results).take(20) {
        let found = result.expect("there are points");
        let (attribute, function) = name.rsplit_once('_').expect("an attribute");
        let values: Vec<f64> = values(attribute)
            .into_iter()
            .enumerate()
            .filter_map(|(i, v)| mask.contains(i).then_some(v))
            .collect();
        let expected = expected(function, &values);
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
