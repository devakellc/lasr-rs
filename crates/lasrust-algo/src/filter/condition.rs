//! Conditions: `attribute operator values` (FX-1 to FX-4).
//!
//! The grammar, the order in which operators are looked for and the points
//! each keeps are those of `src/LASRcore/PointFilter.cpp` of lasR at the
//! reference commit `c16f7aa9`, tag `v0.23` (GPL-3.0, `THIRD_PARTY.md`), but for
//! two things. A text of which lasR reads a part is an error (D124, V151). And
//! lasR says which points are dropped, so that it keeps a value that is not a
//! number with every operator but `==` and `%in%`; here no condition is true
//! for such a value, `!=` and `%out%` included, and the point is dropped (D121,
//! V158).

use std::fmt;

use lasrust_core::PointCloud;

use crate::error::{Error, quote};
use crate::mask::Mask;
use crate::number;
use crate::operand::{BLOCK, Operand};

/// The operators, in the order in which they are looked for in a text: the
/// first of the list that is anywhere in it is its operator.
pub(crate) const OPERATORS: [&str; 10] = [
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

/// The characters that an attribute cannot have in a condition: a text before
/// the operator that holds one is another condition, or an operator written
/// otherwise (D124). The operators in `%` are looked for as they are.
const OF_OPERATORS: [char; 5] = ['<', '>', '=', '!', '&'];

/// The values of `%in%` or `%out%`: sorted, each once.
#[derive(Clone, Debug, PartialEq)]
struct Values(Vec<f64>);

/// Up to this many, a list is searched from its start.
const FEW: usize = 8;

impl Values {
    fn new(mut values: Vec<f64>) -> Self {
        // None is "not a number"; -0 and 0 are equal, as in a comparison.
        values.sort_unstable_by(f64::total_cmp);
        values.dedup();
        Self(values)
    }

    #[inline]
    fn contains(&self, value: f64) -> bool {
        if self.0.len() <= FEW {
            return self.0.contains(&value);
        }
        let at = self.0.partition_point(|&v| v < value);
        self.0.get(at) == Some(&value)
    }
}

/// An operator and its values.
#[derive(Clone, Debug, PartialEq)]
enum Test {
    Equal(f64),
    NotEqual(f64),
    AtLeast(f64),
    AtMost(f64),
    Above(f64),
    Below(f64),
    In(Values),
    Out(Values),
    /// `low ≤ value < high`.
    Between(f64, f64),
    /// `value < low` or `value > high`.
    Outside(f64, f64),
}

/// A condition on one attribute (FX-1).
#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    operand: Operand,
    test: Test,
}

impl Condition {
    /// Parses a condition.
    ///
    /// # Errors
    ///
    /// When there is no operator or no attribute; when the text before the
    /// operator holds another operator or a character of one, as in
    /// `5 < Z <= 10` and `Z < 10 & Z >= 5`, which lasR takes for the name of an
    /// attribute that is not there; when the operator takes another number of
    /// values; and when a value is not a number, whole, where lasR ignores the
    /// text after it (D124, V151).
    pub fn parse(text: &str) -> Result<Self, Error> {
        let text = text.trim_ascii();
        let condition = || quote(text);
        let (operator, at) = OPERATORS
            .iter()
            .find_map(|op| Some((*op, text.find(op)?)))
            .ok_or_else(|| Error::NoOperator {
                condition: condition(),
            })?;
        let attribute = text[..at].trim_ascii();
        if attribute.contains(OF_OPERATORS) || OPERATORS.iter().any(|op| attribute.contains(op)) {
            return Err(Error::NotAnAttribute {
                condition: condition(),
                attribute: quote(attribute),
            });
        }
        let operand = Operand::parse(attribute).ok_or_else(|| Error::NoAttribute {
            condition: condition(),
        })?;
        let values = text[at + operator.len()..].trim_ascii();
        let number = |value: &str| {
            number::f64(value.trim_matches('\t')).ok_or_else(|| Error::Value {
                condition: condition(),
                value: quote(value),
            })
        };
        let count = |expected| Error::ValueCount {
            condition: condition(),
            operator,
            expected,
        };
        let one = || {
            if values.is_empty() {
                return Err(count("one value"));
            }
            number(values)
        };
        let two = || {
            let mut split = values.split(' ');
            let (Some(a), Some(b), None) = (split.next(), split.next(), split.next()) else {
                return Err(count("two values"));
            };
            let (a, b) = (number(a)?, number(b)?);
            Ok(if a > b { (b, a) } else { (a, b) })
        };
        let list = || {
            if values.is_empty() {
                return Err(count("one value or more"));
            }
            let list: Result<Vec<f64>, Error> = values.split(' ').map(number).collect();
            Ok(Values::new(list?))
        };
        let test = match operator {
            "%between%" => two().map(|(low, high)| Test::Between(low, high))?,
            "%outside%" => two().map(|(low, high)| Test::Outside(low, high))?,
            "%in%" => Test::In(list()?),
            "%out%" => Test::Out(list()?),
            "==" => Test::Equal(one()?),
            "!=" => Test::NotEqual(one()?),
            ">=" => Test::AtLeast(one()?),
            "<=" => Test::AtMost(one()?),
            ">" => Test::Above(one()?),
            _ => Test::Below(one()?),
        };
        Ok(Self { operand, test })
    }

    /// The attribute it is about.
    pub fn operand(&self) -> &Operand {
        &self.operand
    }

    /// Drops from `mask` the points of `cloud` that do not meet the
    /// condition.
    ///
    /// # Panics
    ///
    /// When the mask is not of as many points as the cloud.
    pub fn apply(&self, cloud: &PointCloud, mask: &mut Mask) {
        let one = [&self.operand];
        // One loop per operator, whose comparison the compiler sees. None is
        // true for a value that is not a number (D121), which `!=` and the
        // absence from a list are in Rust.
        match &self.test {
            Test::Equal(a) => retain(cloud, mask, one, |[v]| v == *a),
            Test::NotEqual(a) => retain(cloud, mask, one, |[v]| !v.is_nan() && v != *a),
            Test::AtLeast(a) => retain(cloud, mask, one, |[v]| v >= *a),
            Test::AtMost(a) => retain(cloud, mask, one, |[v]| v <= *a),
            Test::Above(a) => retain(cloud, mask, one, |[v]| v > *a),
            Test::Below(a) => retain(cloud, mask, one, |[v]| v < *a),
            Test::In(list) => retain(cloud, mask, one, |[v]| list.contains(v)),
            Test::Out(list) => {
                retain(cloud, mask, one, |[v]| !v.is_nan() && !list.contains(v));
            }
            Test::Between(low, high) => {
                retain(cloud, mask, one, |[v]| v >= *low && v < *high);
            }
            Test::Outside(low, high) => {
                retain(cloud, mask, one, |[v]| v < *low || v > *high);
            }
        }
    }
}

/// Drops from `mask` the points whose values of the `N` operands `keep`
/// refuses. The values are converted in blocks, and the blocks of which no
/// point is left are passed over.
pub(crate) fn retain<const N: usize>(
    cloud: &PointCloud,
    mask: &mut Mask,
    operands: [&Operand; N],
    keep: impl Fn([f64; N]) -> bool,
) {
    assert_eq!(mask.len(), cloud.len(), "the mask of another cloud");
    let mut values = [[0.0; BLOCK]; N];
    for start in (0..cloud.len()).step_by(BLOCK) {
        let len = BLOCK.min(cloud.len() - start);
        let words = mask.words_mut(start, len);
        if words.iter().all(|&w| w == 0) {
            continue;
        }
        for (operand, values) in operands.iter().zip(&mut values) {
            operand.read(cloud, start, &mut values[..len]);
        }
        for (w, word) in words.iter_mut().enumerate() {
            let mut kept = 0;
            for bit in 0..64.min(len - w * 64) {
                let point = std::array::from_fn(|n| values[n][w * 64 + bit]);
                kept |= u64::from(keep(point)) << bit;
            }
            *word &= kept;
        }
    }
}

/// The condition with the canonical name of its attribute and its values in
/// order, which [`Condition::parse`] reads back.
impl fmt::Display for Condition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let show = number::show;
        let operand = &self.operand;
        // `head > 5` would be taken for `head n` (FX-16).
        let gap = if operand.to_string() == "head" {
            ""
        } else {
            " "
        };
        let one = |f: &mut fmt::Formatter<'_>, operator, value| {
            write!(f, "{operand}{gap}{operator} {}", show(value))
        };
        let list = |f: &mut fmt::Formatter<'_>, operator, values: &[f64]| {
            write!(f, "{operand}{gap}{operator}")?;
            values.iter().try_for_each(|&v| write!(f, " {}", show(v)))
        };
        match &self.test {
            Test::Equal(a) => one(f, "==", *a),
            Test::NotEqual(a) => one(f, "!=", *a),
            Test::AtLeast(a) => one(f, ">=", *a),
            Test::AtMost(a) => one(f, "<=", *a),
            Test::Above(a) => one(f, ">", *a),
            Test::Below(a) => one(f, "<", *a),
            Test::In(values) => list(f, "%in%", &values.0),
            Test::Out(values) => list(f, "%out%", &values.0),
            Test::Between(low, high) => list(f, "%between%", &[*low, *high]),
            Test::Outside(low, high) => list(f, "%outside%", &[*low, *high]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lasrust_core::attribute::{Attribute, Scaling, StorageType, canonical};
    use lasrust_core::schema::Schema;

    /// A cloud whose `gpstime` holds `values`, and Z minus them.
    fn cloud(values: &[f64]) -> PointCloud {
        let mut schema = Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, Scaling::IDENTITY);
        schema.push(canonical::GPS_TIME).unwrap();
        let n = values.len();
        let z: Vec<i32> = values.iter().map(|&v| -(v as i32)).collect();
        let columns = vec![
            vec![0i32; n].into(),
            vec![0i32; n].into(),
            z.into(),
            values.to_vec().into(),
        ];
        PointCloud::from_columns(schema, columns, vec![0; n]).unwrap()
    }

    fn kept(condition: &str, values: &[f64]) -> Vec<f64> {
        let mut mask = Mask::all(values.len());
        Condition::parse(condition)
            .unwrap_or_else(|e| panic!("{e}"))
            .apply(&cloud(values), &mut mask);
        mask.iter().map(|i| values[i]).collect()
    }

    #[test]
    fn every_operator_at_its_bounds() {
        let v = [-3.0, 1.0, 2.0, 2.5, 3.0, 4.0];
        for (condition, expected) in [
            ("t == 2", &[2.0][..]),
            ("t != 2", &[-3.0, 1.0, 2.5, 3.0, 4.0]),
            ("t > 2", &[2.5, 3.0, 4.0]),
            ("t >= 2", &[2.0, 2.5, 3.0, 4.0]),
            ("t < 2", &[-3.0, 1.0]),
            ("t <= 2", &[-3.0, 1.0, 2.0]),
            ("t %in% 1 3 7", &[1.0, 3.0]),
            ("t %in% 3", &[3.0]),
            ("t %out% 1 3 7", &[-3.0, 2.0, 2.5, 4.0]),
            // The lower bound is in, the upper one out; swapped, the same.
            ("t %between% 1 3", &[1.0, 2.0, 2.5]),
            ("t %between% 3 1", &[1.0, 2.0, 2.5]),
            ("t %between% 2 2", &[]),
            // Both bounds are out.
            ("t %outside% 1 3", &[-3.0, 4.0]),
            ("t %outside% 3 1", &[-3.0, 4.0]),
            ("t %outside% 2 2", &[-3.0, 1.0, 2.5, 3.0, 4.0]),
            ("|t| >= 3", &[-3.0, 3.0, 4.0]),
            ("|t| == 3", &[-3.0, 3.0]),
            ("z > 0", &[-3.0]),
            ("|Z| %in% 3 4", &[-3.0, 3.0, 4.0]),
            ("t < inf", &v),
            // An attribute that is not there is 0 everywhere (DM-6).
            ("foo == 0", &v),
            ("foo > 0", &[]),
        ] {
            assert_eq!(kept(condition, &v), expected, "{condition}");
        }
    }

    #[test]
    fn spaces_are_optional_around_the_operator_and_at_the_ends() {
        for text in [
            "t>=2",
            " t >=2 ",
            "t\t>=\t2",
            "gps_time   >=   2",
            "t >= +2.0",
        ] {
            assert_eq!(kept(text, &[1.0, 2.0, 3.0]), [2.0, 3.0], "{text:?}");
        }
        assert_eq!(kept("t %in% 1 \t2", &[1.0, 2.0, 3.0]), [1.0, 2.0]);
    }

    #[test]
    fn the_operator_is_found_and_written_back() {
        for (text, shown) in [
            ("Echo Width<5", "Echo Width < 5"),
            ("t %between% 3 1", "gpstime %between% 1 3"),
            ("i %in% 3 1 3 2", "Intensity %in% 1 2 3"),
            ("|z|>805.82", "|Z| > 805.82"),
            ("head>5", "head> 5"),
        ] {
            let parsed = Condition::parse(text).unwrap();
            assert_eq!(parsed.to_string(), shown, "{text}");
            assert_eq!(Condition::parse(shown), Ok(parsed));
        }
        // `5 < z`: the value is on the wrong side.
        let e = Condition::parse("5 < z").unwrap_err().to_string();
        assert!(e.contains("'z' is not a decimal number"), "{e}");
    }

    #[test]
    fn what_is_no_condition_is_an_error() {
        let message = |text: &str| Condition::parse(text).unwrap_err().to_string();
        for text in ["", "  ", "Z", "Z = 5", "keep_first", "Z %within% 1 2"] {
            assert!(message(text).contains("has no operator"), "{text}");
        }
        for text in ["> 5", " == 5", "|| > 5"] {
            assert!(message(text).contains("has no attribute"), "{text}");
        }
        for (text, takes) in [
            ("Z >", "> takes one value"),
            ("Z %in%", "%in% takes one value or more"),
            ("Z %between% 1", "%between% takes two values"),
            ("Z %between% 1  2", "%between% takes two values"),
            ("Z %outside% 1 2 3", "%outside% takes two values"),
        ] {
            assert!(message(text).contains(takes), "{}", message(text));
        }
        // lasR reads the number and ignores the rest (V151).
        for (text, value) in [
            ("Z > 805 & Z < 810", "805 & Z < 810"),
            ("Z < 810 < 805", "810 < 805"),
            ("Z > 805m", "805m"),
            ("Z > 805,5", "805,5"),
            ("Z > 0x320", "0x320"),
            ("Z %in% 1\t2", "1\\t2"),
            ("Z %in% 1  2", ""),
            ("Z > nan", "nan"),
            ("Z > 1e999", "1e999"),
        ] {
            let e = message(text);
            let quoted = format!("'{value}' is not a decimal number");
            assert!(e.contains(&quoted), "{text}: {e}");
        }
    }

    /// D124: the text before the operator is one attribute. lasR takes these
    /// for the names of attributes that are not there, which read as 0, and
    /// keeps every point or none (V151).
    #[test]
    fn an_operator_in_the_attribute_is_an_error() {
        for (text, attribute) in [
            ("Z < 10 & Z >= -5", "Z < 10 & Z"),
            ("Z > 5 & class != 2", "Z > 5 & class"),
            ("Z > 5 & class == 2", "Z > 5 & class"),
            ("5 < Z <= 10", "5 < Z"),
            ("Z =< 5", "Z ="),
            ("Z => 5", "Z ="),
            ("a!==5", "a!"),
            ("a & b > 5", "a & b"),
            ("Z %in% 1 2, class %between% 1 3", "Z %in% 1 2, class"),
        ] {
            let e = Condition::parse(text).unwrap_err();
            assert!(
                matches!(&e, Error::NotAnAttribute { attribute: a, .. } if a == attribute),
                "{text}: {e:?}"
            );
            let e = e.to_string();
            assert!(
                e.contains("give several conditions as several filters"),
                "{e}"
            );
        }
        // Other signs are for names.
        for name in ["Echo Width", "% cover", "a-b", "(x)", "a|b", "Größe"] {
            let condition = Condition::parse(&format!("{name} > 5")).unwrap();
            assert_eq!(condition.operand().name(), name);
        }
    }

    /// D121: no condition is true for a value that is not a number, `!=`
    /// and `%out%` included, where lasR keeps the point with every operator
    /// but `==` and `%in%` (V158).
    #[test]
    fn a_value_that_is_not_a_number_meets_no_condition() {
        let v = [1.0, f64::NAN, 3.0, -f64::NAN];
        for condition in [
            "t > 2",
            "t >= 2",
            "t < 2",
            "t <= 2",
            "t != 2",
            "t %out% 1 2",
            "t %between% 0 2",
            "t %outside% 0 2",
            "t == 1",
            "t %in% 1 2",
            "t %in% 1 2 3 4 5 6 7 8 9 10",
            "|t| > 2",
        ] {
            assert!(
                !kept(condition, &v).iter().any(|v| v.is_nan()),
                "{condition}"
            );
        }
        // The other points are not touched.
        assert_eq!(kept("t != 1", &v), [3.0]);
        assert_eq!(kept("t %out% 1 2", &v), [3.0]);
        assert_eq!(kept("t < Inf", &v), [1.0, 3.0]);
        assert_eq!(kept("t != 7", &[f64::INFINITY]), [f64::INFINITY]);
    }

    #[test]
    fn a_long_list_is_searched_as_a_short_one() {
        let values: Vec<f64> = (0..100).map(|i| f64::from(i) / 2.0).collect();
        let list: Vec<String> = (0..40).rev().map(|i| i.to_string()).collect();
        let list = list.join(" ");
        let whole: Vec<f64> = (0..40).map(f64::from).collect();
        assert_eq!(kept(&format!("t %in% {list}"), &values), whole);
        let others = kept(&format!("t %out% {list}"), &values);
        assert_eq!(others.len(), 60);
        assert!(others.iter().all(|v| !whole.contains(v)));
        assert_eq!(kept("t %in% -0", &[0.0, 1.0]), [0.0]);
        assert_eq!(kept("t %in% -0 1 2 3 4 5 6 7 8 9", &[0.0, 10.0]), [0.0]);
    }

    /// Clouds around the sizes of a word and of a block, and points dropped
    /// before.
    #[test]
    fn whole_columns_give_what_each_point_gives() {
        for n in [0, 1, 63, 64, 65, 1023, 1024, 1025, 2500] {
            let values: Vec<f64> = (0..n).map(|i| f64::from(i * 7 % 13)).collect();
            let expected = |i: usize| values[i] > 6.0 && i >= n as usize / 2;
            let mut mask = Mask::from_fn(values.len(), |i| i >= n as usize / 2);
            Condition::parse("t > 6")
                .unwrap()
                .apply(&cloud(&values), &mut mask);
            assert_eq!(mask, Mask::from_fn(values.len(), expected), "{n}");
        }
    }

    /// The value is the two rounded operations of DM-16, as lasR computes it.
    #[test]
    fn values_are_compared_as_lasr_computes_them() {
        let mut schema = Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, Scaling::IDENTITY);
        let scaling = Scaling::new(0.1, 0.0).unwrap();
        schema
            .push(Attribute::new("v", StorageType::U8, scaling, ""))
            .unwrap();
        let zeros = || vec![0i32; 2].into();
        let columns = vec![zeros(), zeros(), zeros(), vec![3u8, 5].into()];
        let cloud = PointCloud::from_columns(schema, columns, vec![0; 2]).unwrap();
        // 0.1 × 3 is 0.30000000000000004.
        for (text, count) in [("v == 0.3", 0), ("v > 0.3", 2), ("v == 0.5", 1)] {
            let mut mask = Mask::all(2);
            Condition::parse(text).unwrap().apply(&cloud, &mut mask);
            assert_eq!(mask.count(), count, "{text}");
        }
    }
}
