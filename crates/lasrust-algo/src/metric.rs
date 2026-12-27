//! Metrics: `attribute_function` (FX-10 to FX-12), one `f32` for the points
//! of a cell or a chunk.
//!
//! The functions and their formulas are those of `src/LASRcore/Metrics.cpp`
//! of lasR at the reference commit `c16f7aa9`, tag `v0.23` (GPL-3.0,
//! `THIRD_PARTY.md`), but where section 12 of the specification says
//! otherwise: `mode` where values tie (V26), `skew` and `kurt` (V44, V56),
//! and what goes wrong in 32 bits above 2²⁴ points (V152).
//!
//! The values of an attribute are gathered once in a [`Sample`], in the order
//! of the points, which the sums follow; the sorted values are made once, for
//! the functions that need them. A sample keeps its memory from one use to
//! the next.
//!
//! A value that is not a number, which an attribute stored as a float may
//! hold, is passed over by `max`, `min`, `mode` and `above`, as in lasR, and
//! makes the other functions but `count` give one (V156).

use std::fmt;

use lasrust_core::{NODATA, PointCloud, Schema};

use crate::error::{Error, quote};
use crate::mask::Mask;
use crate::number;
use crate::operand::{BLOCK, Operand, Unread, names, unread};

/// The function of a metric (FX-10, FX-11).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Function {
    /// `max`: the largest value.
    Max,
    /// `min`: the smallest value.
    Min,
    /// `mean`: the sum divided by the number.
    Mean,
    /// `median`: the percentile 50.
    Median,
    /// `sd`: the standard deviation, with n − 1.
    Sd,
    /// `cv`: `sd / mean`, not a percentage.
    Cv,
    /// `sum`: the sum.
    Sum,
    /// `count`: the number of points, whatever the attribute.
    Count,
    /// `mode`: the smallest of the most frequent values (V26).
    Mode,
    /// `pNN`: the percentile NN, from 0 to 100.
    Percentile(f32),
    /// `aboveNN`: the part of the values strictly above NN, from 0 to 1.
    Above(f32),
    /// `skew`: the skewness of the population.
    Skew,
    /// `kurt`: the kurtosis of the population, not in excess.
    Kurt,
}

/// The functions without parameter.
const PLAIN: [(&str, Function); 11] = [
    ("max", Function::Max),
    ("min", Function::Min),
    ("mean", Function::Mean),
    ("median", Function::Median),
    ("sd", Function::Sd),
    ("cv", Function::Cv),
    ("sum", Function::Sum),
    ("count", Function::Count),
    ("mode", Function::Mode),
    ("skew", Function::Skew),
    ("kurt", Function::Kurt),
];

/// A metric: a function of an attribute.
#[derive(Clone, Debug, PartialEq)]
pub struct Metric {
    operand: Operand,
    function: Function,
}

impl Metric {
    /// Parses the name of a metric: `attribute_function`, or a function of
    /// `Z`. The attribute may be an alias or an absolute value (DM-5, FX-3).
    ///
    /// The name is split at its last underscore, since no function holds
    /// one, so that an attribute whose name does can be used; lasR splits it
    /// at the first, and ignores the text after the number of `p` and
    /// `above` (V150, D123).
    ///
    /// # Errors
    ///
    /// When there is no such function, when `p` or `above` is not followed by
    /// a number and nothing else, when a percentile is not between 0 and 100,
    /// and when an underscore follows no attribute.
    pub fn parse(name: &str) -> Result<Self, Error> {
        let (operand, function) = match name.rsplit_once('_') {
            None => (Operand::canonical("Z"), name),
            Some((attribute, function)) => {
                let operand =
                    Operand::parse(attribute).ok_or_else(|| Error::NoMetricAttribute {
                        metric: quote(name),
                    })?;
                (operand, function)
            }
        };
        let plain = PLAIN.iter().find(|(text, _)| *text == function);
        let parameter = |text: &str| {
            let value = number::f32(text).filter(|v| v.is_finite());
            value.ok_or_else(|| Error::Parameter {
                metric: quote(name),
            })
        };
        let function = if let Some((_, function)) = plain {
            *function
        } else if let Some(text) = function.strip_prefix("above") {
            Function::Above(parameter(text)?)
        } else if let Some(text) = function.strip_prefix('p') {
            let rank = parameter(text)?;
            if !(0.0..=100.0).contains(&rank) {
                return Err(Error::Percentile {
                    metric: quote(name),
                });
            }
            Function::Percentile(rank)
        } else {
            return Err(Error::Function {
                metric: quote(name),
                function: quote(function),
            });
        };
        Ok(Self { operand, function })
    }

    /// The attribute.
    pub fn operand(&self) -> &Operand {
        &self.operand
    }

    /// The function.
    pub fn function(&self) -> Function {
        self.function
    }

    /// Whether it reads the values of its attribute: `count` does not.
    fn reads(&self) -> bool {
        self.function != Function::Count
    }
}

/// The function as [`Metric::parse`] reads it.
impl fmt::Display for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let number = |v: f32| {
            let size = v.abs();
            if size == 0.0 || (1e-5..1e9).contains(&size) {
                format!("{v}")
            } else {
                format!("{v:e}")
            }
        };
        match self {
            Self::Percentile(p) => write!(f, "p{}", number(*p)),
            Self::Above(h) => write!(f, "above{}", number(*h)),
            plain => {
                let found = PLAIN.iter().find(|(_, function)| function == plain);
                f.write_str(found.map_or("", |(name, _)| name))
            }
        }
    }
}

/// The metric with the canonical name of its attribute, which
/// [`Metric::parse`] reads back. The results of a stage are under the name
/// that the pipeline gives.
impl fmt::Display for Metric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}_{}", self.operand, self.function)
    }
}

/// The values of one attribute for the points of a cell or a chunk, and what
/// the functions derive from them, each made once.
#[derive(Clone, Debug, Default)]
pub struct Sample {
    /// In the order of the points.
    values: Vec<f64>,
    /// The values that are numbers, in ascending order, once `is_sorted`.
    sorted: Vec<f64>,
    is_sorted: bool,
    /// The sum of the values in the order of the points.
    sum: Option<f64>,
}

impl Sample {
    /// An empty sample.
    pub fn new() -> Self {
        Self::default()
    }

    /// Empties the sample, and keeps its memory.
    pub fn clear(&mut self) {
        self.values.clear();
        self.changed();
    }

    fn changed(&mut self) {
        self.sorted.clear();
        self.is_sorted = false;
        self.sum = None;
    }

    /// Adds a value.
    pub fn push(&mut self, value: f64) {
        self.values.push(value);
        self.changed();
    }

    /// Adds the values of an attribute for the points of a cloud that `mask`
    /// keeps, in their order.
    ///
    /// # Panics
    ///
    /// When the mask is not of as many points as the cloud.
    pub fn extend(&mut self, cloud: &PointCloud, operand: &Operand, mask: &Mask) {
        assert_eq!(mask.len(), cloud.len(), "the mask of another cloud");
        self.changed();
        self.values.reserve(mask.count());
        let mut block = [0.0; BLOCK];
        // The block that is converted: none yet.
        let mut from = usize::MAX;
        for point in mask.iter() {
            let start = point - point % BLOCK;
            if start != from {
                let len = BLOCK.min(cloud.len() - start);
                operand.read(cloud, start, &mut block[..len]);
                from = start;
            }
            self.values.push(block[point - start]);
        }
    }

    /// The number of values.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Whether there is no value.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The function of the values (FX-11). Without value a count is 0 and
    /// any other function gives `None` (ST-3); the no-data value is that of
    /// functions that these values do not define.
    pub fn evaluate(&mut self, function: Function) -> Option<f32> {
        if function == Function::Count {
            return Some(self.values.len() as f32);
        }
        if self.values.is_empty() {
            return None;
        }
        Some(match function {
            Function::Count => unreachable!("answered above"),
            Function::Max => self.extreme(f64::max),
            Function::Min => self.extreme(f64::min),
            Function::Mean => self.mean() as f32,
            Function::Median => self.percentile(50.0),
            Function::Sd => self.sd(),
            Function::Cv => self.cv(),
            Function::Sum => self.sum() as f32,
            Function::Mode => self.mode(),
            Function::Percentile(rank) => self.percentile(rank),
            Function::Above(limit) => self.above(limit),
            Function::Skew => self.moment(|d, m2| (d * d * d, m2 * m2.sqrt())),
            Function::Kurt => self.moment(|d, m2| (d * d * d * d, m2 * m2)),
        })
    }

    /// `f64::max` and `f64::min` pass over what is not a number.
    fn extreme(&self, of: fn(f64, f64) -> f64) -> f32 {
        self.values.iter().copied().fold(f64::NAN, of) as f32
    }

    fn sum(&mut self) -> f64 {
        *self.sum.get_or_insert_with(|| self.values.iter().sum())
    }

    fn mean(&mut self) -> f64 {
        self.sum() / self.values.len() as f64
    }

    fn sd(&mut self) -> f32 {
        let n = self.values.len();
        if n < 2 {
            return NODATA;
        }
        let mean = self.mean();
        let squares: f64 = self.values.iter().map(|x| (x - mean) * (x - mean)).sum();
        (squares / (n - 1) as f64).sqrt() as f32
    }

    /// In 32 bits, from the mean and the deviation in 32 bits.
    fn cv(&mut self) -> f32 {
        let (mean, sd) = (self.mean() as f32, self.sd());
        if mean == 0.0 || mean == NODATA || sd == NODATA {
            NODATA
        } else {
            sd / mean
        }
    }

    /// `Σ power(x − mean) / n` divided by the power of the second moment.
    /// No-data under two values and when they are all equal.
    fn moment(&mut self, power: impl Fn(f64, f64) -> (f64, f64)) -> f32 {
        let first = self.values[0];
        if self.values.len() < 2 || self.values.iter().all(|&x| x == first) {
            return NODATA;
        }
        let n = self.values.len() as f64;
        let mean = self.mean();
        let m2 = self
            .values
            .iter()
            .map(|x| (x - mean) * (x - mean))
            .sum::<f64>()
            / n;
        let sum: f64 = self.values.iter().map(|x| power(x - mean, m2).0).sum();
        let scale = power(0.0, m2).1;
        // Values so close that the square of what separates them is 0.
        if scale == 0.0 {
            return NODATA;
        }
        (sum / n / scale) as f32
    }

    /// The number of values above, divided in 32 bits.
    fn above(&self, limit: f32) -> f32 {
        let limit = f64::from(limit);
        let above = self.values.iter().filter(|&&x| x > limit).count();
        above as f32 / self.values.len() as f32
    }

    fn sort(&mut self) {
        if !self.is_sorted {
            let numbers = self.values.iter().copied().filter(|x| !x.is_nan());
            self.sorted.extend(numbers);
            self.sorted.sort_unstable_by(f64::total_cmp);
            self.is_sorted = true;
        }
    }

    /// `MetricManager::percentile`: the value between the two whose numbers
    /// are next to the rank, in 64 bits.
    fn percentile(&mut self, percent: f32) -> f32 {
        self.sort();
        let n = self.values.len();
        if self.sorted.len() < n {
            return f32::NAN;
        }
        // Both ends whatever the arithmetic: 0 is the least value and 100
        // the greatest.
        if percent == 0.0 {
            return self.sorted[0] as f32;
        }
        if percent == 100.0 {
            return self.sorted[n - 1] as f32;
        }
        let rank = rank(percent, n);
        // Below 100, a rank is below n but for rounding.
        let at = |rank: f64| self.sorted[(rank as usize).clamp(1, n) - 1];
        let (low, high) = (at(rank.floor()), at(rank.ceil()));
        (low + (high - low) * rank.fract()) as f32
    }

    /// The first of the longest runs of equal values, in ascending order.
    fn mode(&mut self) -> f32 {
        self.sort();
        let mut best: &[f64] = &[];
        for run in self.sorted.chunk_by(|a, b| a == b) {
            if run.len() > best.len() {
                best = run;
            }
        }
        best.first().map_or(f32::NAN, |&value| value as f32)
    }
}

/// The most values whose number an `f32` holds, and every whole number below.
const EXACT_IN_32_BITS: usize = 1 << 24;

/// The rank of a percentile among `n` values numbered from 1:
/// `percent / 100 × (n − 1) + 1`.
///
/// Up to 2²⁴ values every operation is in 32 bits, so that the result is
/// lasR's to the last bit. Beyond, 32 bits hold every second whole number, then
/// every fourth, and no part of one: lasR's rank is off by whole values, and
/// may lie past the last (V152). The rank is then computed in 64 bits, from the
/// decimal number that `percent` stands for: 99.9, not the 99.90000153 that
/// an `f32` holds, which is 0.7 of a value away among 45 million.
fn rank(percent: f32, n: usize) -> f64 {
    if n <= EXACT_IN_32_BITS {
        return f64::from((percent / 100.0) * (n as f32 - 1.0) + 1.0);
    }
    // The shortest decimal number that reads as this `f32`.
    let decimal = percent.to_string().parse().unwrap_or(f64::from(percent));
    decimal / 100.0 * (n - 1) as f64 + 1.0
}

/// The metrics of a stage, in the order given, evaluated together: the
/// values of an attribute are gathered once for all its metrics.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MetricSet {
    metrics: Vec<Metric>,
    /// The indexes of the metrics of each attribute.
    groups: Vec<Vec<usize>>,
}

impl MetricSet {
    /// Parses the names of metrics.
    ///
    /// # Errors
    ///
    /// Those of [`Metric::parse`].
    pub fn parse<S: AsRef<str>>(names: &[S]) -> Result<Self, Error> {
        // In one block, since a list that grows holds three times its size,
        // but no more than the text can hold: no name is shorter than `sd`.
        let text: usize = names.iter().map(|name| name.as_ref().len()).sum();
        let mut metrics = Vec::with_capacity(names.len().min(text / 2));
        for name in names {
            metrics.push(Metric::parse(name.as_ref())?);
        }
        let mut index = std::collections::HashMap::new();
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for (i, metric) in metrics.iter().enumerate().filter(|(_, m)| m.reads()) {
            let group = *index.entry(metric.operand.clone()).or_insert_with(|| {
                groups.push(Vec::with_capacity(1));
                groups.len() - 1
            });
            groups[group].push(i);
        }
        Ok(Self { metrics, groups })
    }

    /// The metrics, in the order given.
    pub fn metrics(&self) -> &[Metric] {
        &self.metrics
    }

    /// The names of the attributes whose values they read, each once: those
    /// that a read must select.
    pub fn attributes(&self) -> Vec<String> {
        names(self.groups.iter().map(|g| &self.metrics[g[0]].operand))
    }

    /// The attributes that read as 0 on clouds of this schema, to warn of
    /// (DM-6).
    pub fn unread(&self, schema: &Schema) -> Vec<Unread> {
        unread(&self.attributes(), schema)
    }

    /// Each metric for a chunk without points: 0 for a count, `None` for any
    /// other (ST-3, D25).
    pub fn without_points(&self) -> Vec<Option<f32>> {
        let of = |metric: &Metric| (!metric.reads()).then_some(0.0);
        self.metrics.iter().map(of).collect()
    }

    /// Each metric for the points of a cloud that `mask` keeps, in the order
    /// of the metrics. Without point a count is 0 and any other metric
    /// `None` (ST-3). `sample` lends its memory.
    ///
    /// # Panics
    ///
    /// When the mask is not of as many points as the cloud.
    pub fn evaluate(
        &self,
        cloud: &PointCloud,
        mask: &Mask,
        sample: &mut Sample,
    ) -> Vec<Option<f32>> {
        self.of_samples(mask.count(), sample, |operand, sample| {
            sample.extend(cloud, operand, mask);
        })
    }

    /// As [`evaluate`](Self::evaluate), for these points of the cloud, in their order.
    ///
    /// # Panics
    ///
    /// When the cloud has no such point.
    pub fn evaluate_points(
        &self,
        cloud: &PointCloud,
        points: impl ExactSizeIterator<Item = u32> + Clone,
        sample: &mut Sample,
    ) -> Vec<Option<f32>> {
        self.of_samples(points.len(), sample, |operand, sample| {
            let values = operand.of(cloud);
            for point in points.clone() {
                sample.push(values.point(point as usize));
            }
        })
    }

    /// The metrics of `count` points, whose values of an attribute `extend` gives.
    fn of_samples(
        &self,
        count: usize,
        sample: &mut Sample,
        extend: impl Fn(&Operand, &mut Sample),
    ) -> Vec<Option<f32>> {
        let mut results = vec![Some(count as f32); self.metrics.len()];
        for group in &self.groups {
            sample.clear();
            extend(&self.metrics[group[0]].operand, sample);
            for &i in group {
                results[i] = sample.evaluate(self.metrics[i].function);
            }
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lasrust_core::attribute::{Attribute, Scaling, StorageType, canonical};

    fn sample(values: &[f64]) -> Sample {
        let mut sample = Sample::new();
        values.iter().for_each(|&v| sample.push(v));
        sample
    }

    fn of(function: &str, values: &[f64]) -> f32 {
        let metric = Metric::parse(function).unwrap_or_else(|e| panic!("{e}"));
        sample(values).evaluate(metric.function()).unwrap()
    }

    #[test]
    fn the_formulas_of_fx_11() {
        // Mean 3, squares of deviations 4, 1, 1, 0, 0, 16: 22 in all.
        let v = [1.0, 2.0, 2.0, 3.0, 3.0, 7.0];
        let m2 = 22.0f64 / 6.0;
        for (function, expected) in [
            ("max", 7.0),
            ("min", 1.0),
            ("sum", 18.0),
            ("count", 6.0),
            ("mean", 3.0),
            ("sd", 4.4f64.sqrt()),
            ("cv", f64::from(4.4f64.sqrt() as f32 / 3.0f32)),
            ("median", 2.5),
            ("p0", 1.0),
            ("p100", 7.0),
            ("p50", 2.5),
            // Rank 1 + 0.9 × 5 = 5.5.
            ("p90", 5.0),
            ("above2", 0.5),
            ("above2.5", 0.5),
            ("above7", 0.0),
            ("above-5", 1.0),
            // 2 and 3 are there twice.
            ("mode", 2.0),
            ("skew", (-8.0 - 1.0 - 1.0 + 64.0) / 6.0 / m2.powf(1.5)),
            ("kurt", (16.0 + 1.0 + 1.0 + 256.0) / 6.0 / (m2 * m2)),
        ] {
            let found = of(function, &v);
            assert_eq!(found, expected as f32, "{function}");
        }
        // The order of the points does not matter to the mode.
        assert_eq!(of("mode", &[3.0, 7.0, 3.0, 2.0, 2.0]), 2.0);
        assert_eq!(of("mode", &[3.0, 7.0, 3.0, 2.0]), 3.0);
    }

    #[test]
    fn what_values_do_not_define_is_no_data() {
        for function in ["sd", "cv", "skew", "kurt"] {
            assert_eq!(of(function, &[5.0]), NODATA, "{function}");
        }
        for (function, expected) in [
            ("mean", 5.0),
            ("median", 5.0),
            ("p99", 5.0),
            ("mode", 5.0),
            ("above4", 1.0),
        ] {
            assert_eq!(of(function, &[5.0]), expected, "{function}");
        }
        // Equal values whose mean in 64 bits is not theirs: 0.1 three times
        // is 0.30000000000000004.
        let equal = [0.1; 3];
        assert_ne!(equal.iter().sum::<f64>() / 3.0, 0.1);
        for function in ["skew", "kurt"] {
            assert_eq!(of(function, &equal), NODATA, "{function}");
            assert_eq!(of(function, &[1e-200, 2e-200]), NODATA, "{function}");
        }
        assert_eq!(of("cv", &[-1.0, 1.0]), NODATA);
        assert_eq!(of("cv", &[-9999.0, -9999.0]), NODATA);
        assert_eq!(of("cv", &[5.0, 5.0]), 0.0);
        // Without value: a count, and nothing else.
        let mut empty = Sample::new();
        for (name, function) in PLAIN {
            let expected = (name == "count").then_some(0.0);
            assert_eq!(empty.evaluate(function), expected, "{name}");
        }
        assert_eq!(empty.evaluate(Function::Percentile(50.0)), None);
        assert_eq!(empty.evaluate(Function::Above(5.0)), None);
    }

    /// Up to 2²⁴ values every operation of the rank is in 32 bits, as in
    /// lasR: the 99.9
    /// percentile of 5,994 values has the rank 5988.0068359375 there, and
    /// 5988.007 in 64 bits, 5988.00732421875 once rounded to 32. The values
    /// step from 0 to 1 after it, so that the result is its fraction.
    #[test]
    fn ranks_are_computed_in_32_bits() {
        let step: Vec<f64> = (1..=5_994)
            .map(|i| f64::from(u8::from(i >= 5_989)))
            .collect();
        assert_eq!(of("p99.9", &step), 0.006_835_937_5);
    }

    /// V152: above 2²⁴ values, where `n` in 32 bits rounds up (2²⁴ + 3) and
    /// where it rounds down (2²⁴ + 1).
    #[test]
    #[cfg_attr(miri, ignore = "slow under Miri")]
    fn percentiles_of_very_many_values() {
        let mut sample = Sample::new();
        for more in [1, 3] {
            let n = EXACT_IN_32_BITS + more;
            assert_eq!(n as f32 as usize > n, more == 3);
            // One value below and one above all the others, not at the ends.
            sample.clear();
            sample.values.resize(n, 1.0);
            (sample.values[7], sample.values[n / 2]) = (5.0, -5.0);
            assert_eq!(sample.evaluate(Function::Percentile(100.0)), Some(5.0));
            assert_eq!(sample.evaluate(Function::Percentile(0.0)), Some(-5.0));
            assert_eq!(sample.evaluate(Function::Max), Some(5.0));
            assert_eq!(sample.evaluate(Function::Median), Some(1.0));
            // Every value is counted, where a 32-bit counter stops at 2²⁴.
            assert_eq!(sample.evaluate(Function::Above(-10.0)), Some(1.0));
            let above = sample.evaluate(Function::Above(1.0));
            assert_eq!(above, Some(1.0 / n as f32));
        }
    }

    /// The rank against whole numbers: `thousandths / 1000 × (n − 1) + 1`.
    /// In 32 bits up to 2²⁴ values, as lasR; in 64 beyond.
    #[test]
    fn ranks_are_exact_above_2_24_values() {
        const N: usize = EXACT_IN_32_BITS;
        for n in [
            N + 1,
            N + 2,
            N + 3,
            2 * N + 1,
            45_243_335,
            u32::MAX as usize,
        ] {
            for (percent, thousandths) in [
                (50.0, 500),
                (99.9, 999),
                (99.0, 990),
                (97.5, 975),
                (0.1, 1),
                (33.3, 333),
            ] {
                let exact = (n - 1) * thousandths;
                let found = rank(percent, n);
                let expected = (exact / 1000 + 1) as f64 + (exact % 1000) as f64 / 1000.0;
                assert!(
                    (found - expected).abs() < 2e-6,
                    "p{percent} of {n}: {found} {expected}"
                );
                assert!(found <= n as f64);
            }
        }
        // The median of an even number of values is between two of them; in
        // 32 bits it is one of them.
        assert_eq!(rank(50.0, N + 2).fract(), 0.5);
        for n in [N - 1, N] {
            let in_32_bits = (99.9f32 / 100.0) * (n as f32 - 1.0) + 1.0;
            assert_eq!(rank(99.9, n), f64::from(in_32_bits));
        }
    }

    /// V156. lasR gives the same but for the functions that sort, where
    /// what it gives depends on where the value stands.
    #[test]
    fn values_that_are_not_numbers() {
        let v = [2.0, f64::NAN, 2.0, 1.0, -f64::NAN, f64::NAN];
        for (function, expected) in [
            ("max", 2.0),
            ("min", 1.0),
            ("mode", 2.0),
            ("count", 6.0),
            ("above1", 2.0 / 6.0),
        ] {
            assert_eq!(of(function, &v), expected, "{function}");
        }
        for function in [
            "mean", "sum", "sd", "cv", "median", "p0", "p100", "skew", "kurt",
        ] {
            assert!(of(function, &v).is_nan(), "{function}");
        }
        for function in ["max", "min", "mode"] {
            assert!(of(function, &[f64::NAN]).is_nan(), "{function}");
        }
        // One value is under two, whatever it is, as in lasR.
        for function in ["sd", "skew", "kurt", "cv"] {
            assert_eq!(of(function, &[f64::NAN]), NODATA, "{function}");
            assert!(of(function, &[f64::NAN; 2]).is_nan(), "{function}");
        }
    }

    #[test]
    fn names_are_an_attribute_and_a_function() {
        for (name, attribute, absolute, function) in [
            ("max", "Z", false, Function::Max),
            ("p95", "Z", false, Function::Percentile(95.0)),
            ("above2.5", "Z", false, Function::Above(2.5)),
            ("z_p97.5", "Z", false, Function::Percentile(97.5)),
            ("z_p+50", "Z", false, Function::Percentile(50.0)),
            ("z_p1e1", "Z", false, Function::Percentile(10.0)),
            ("z_above-5", "Z", false, Function::Above(-5.0)),
            ("i_mean", "Intensity", false, Function::Mean),
            ("p_max", "PointSourceID", false, Function::Max),
            ("|a|_mean", "ScanAngle", true, Function::Mean),
            ("|ScanAngle|_max", "ScanAngle", true, Function::Max),
            ("Echo Width_sd", "Echo Width", false, Function::Sd),
            // Names that hold an underscore (V150): errors in lasR.
            ("gps_time_min", "gpstime", false, Function::Min),
            (
                "point_source_id_mode",
                "PointSourceID",
                false,
                Function::Mode,
            ),
            ("t4_scaled_max", "t4_scaled", false, Function::Max),
            (
                "|t4_scaled|_p50",
                "t4_scaled",
                true,
                Function::Percentile(50.0),
            ),
            // Also names that lasR takes for a function and its tail.
            ("z_p99_max", "z_p99", false, Function::Max),
        ] {
            let metric = Metric::parse(name).unwrap_or_else(|e| panic!("{e}"));
            let operand = metric.operand();
            assert_eq!(
                (operand.name(), operand.is_absolute()),
                (attribute, absolute)
            );
            assert_eq!(metric.function(), function, "{name}");
            assert_eq!(Metric::parse(&metric.to_string()), Ok(metric), "{name}");
        }
    }

    #[test]
    fn what_is_no_metric_is_an_error() {
        let error = |name: &str| Metric::parse(name).unwrap_err();
        for name in [
            "", "z_", "z_max ", "Z_MAX", "z_skew3", "foo", "z_mean_", "z max",
        ] {
            assert!(matches!(error(name), Error::Function { .. }), "{name}");
        }
        for name in [
            "z_p",
            "z_above",
            "z_pmax",
            "z_p50x",
            "z_above820m",
            "z_p0x10",
            "z_pnan",
            "z_aboveinf",
            "z_above1e50",
            "z_p 50",
        ] {
            assert!(matches!(error(name), Error::Parameter { .. }), "{name}");
        }
        // Text after the number, which lasR ignores (V150).
        for name in ["z_p99_junk", "z_above820_5"] {
            assert!(matches!(error(name), Error::Function { .. }), "{name}");
        }
        for name in ["z_p101", "z_p-1", "p100.001"] {
            assert!(matches!(error(name), Error::Percentile { .. }), "{name}");
        }
        for name in ["_max", "||_max", " _p50"] {
            assert!(
                matches!(error(name), Error::NoMetricAttribute { .. }),
                "{name}"
            );
        }
        let e = error("t4_scaled_avg").to_string();
        assert!(e.contains("'t4_scaled_avg'") && e.contains("'avg'"), "{e}");
    }

    #[test]
    fn a_set_gathers_each_attribute_once() {
        let mut schema = Schema::new(
            Scaling::IDENTITY,
            Scaling::IDENTITY,
            Scaling::new(0.5, 0.0).unwrap(),
        );
        schema.push(canonical::INTENSITY).unwrap();
        schema
            .push(Attribute::new(
                "t_x",
                StorageType::F64,
                Scaling::IDENTITY,
                "",
            ))
            .unwrap();
        let n = 3000;
        let columns = vec![
            vec![0i32; n].into(),
            vec![0i32; n].into(),
            (0..n as i32).map(|i| i - 1500).collect::<Vec<_>>().into(),
            (0..n as u16).collect::<Vec<_>>().into(),
            vec![0.25f64; n].into(),
        ];
        let cloud = PointCloud::from_columns(schema, columns, vec![0; n]).unwrap();
        let names = [
            "z_max",
            "i_max",
            "count",
            "|z|_min",
            "min",
            "t_x_sum",
            "foo_max",
            "foo_count",
            "bar_count",
            "i_max",
        ];
        let set = MetricSet::parse(&names).unwrap();
        assert_eq!(set.metrics().len(), names.len());
        assert_eq!(set.attributes(), ["Z", "Intensity", "t_x", "foo"]);
        // `count` reads nothing: only `foo_max` is told of.
        let unread = set.unread(cloud.schema());
        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0].attribute, "foo");
        let mut sample = Sample::new();
        // Points 1, 501, ... 2501, over three blocks.
        let mask = Mask::from_fn(n, |i| i % 500 == 1);
        let expected = [500.5, 2501.0, 6.0, 0.5, -749.5, 1.5, 0.0, 6.0, 6.0, 2501.0];
        assert_eq!(set.evaluate(&cloud, &mask, &mut sample), expected.map(Some));
        let points = (0..6u32).map(|i| i * 500 + 1);
        let found = set.evaluate_points(&cloud, points, &mut sample);
        assert_eq!(found, expected.map(Some));
        let found = set.evaluate_points(&cloud, [].into_iter(), &mut sample);
        assert_eq!(found, set.without_points());
        let none = Mask::from_fn(n, |_| false);
        let empty = set.evaluate(&cloud, &none, &mut sample);
        for (name, value) in names.iter().zip(empty) {
            assert_eq!(value, name.ends_with("count").then_some(0.0), "{name}");
        }
        let nothing = MetricSet::parse::<&str>(&[]).unwrap();
        assert!(nothing.evaluate(&cloud, &mask, &mut sample).is_empty());
    }
}
