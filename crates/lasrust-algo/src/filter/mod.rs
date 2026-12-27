//! Filters: the texts of the `filter` key of a stage, parsed once (7.1,
//! 7.2).
//!
//! A stage takes conditions ([`StageFilter`], FX-1 to FX-4); the reader takes
//! flags and `head n` too ([`ReaderFilter`], FX-5 to FX-9, FX-16). What a
//! text is, a condition, flags or `head n`, is decided as in lasR
//! (`FilterParser::parse` and `LASio::query` at the reference commit).

mod condition;
mod flags;

use std::num::NonZeroU64;
use std::ops::Range;

use lasrust_core::{PointCloud, Schema};

pub use condition::Condition;

use crate::error::{Error, quote};
use crate::mask::Mask;
use crate::number;
use crate::operand::{Operand, Unread, names, unread};
use flags::Flags;

/// A text of a filter, by how it starts.
enum Kind<'a> {
    /// No condition: lasR's builders write `""` for "no filter".
    Empty,
    /// Flags: the text starts with one (FX-5). One that starts with a
    /// negative number, as `-5 < Z <= 10`, is a condition, and a wrong one.
    Flags(&'a str),
    /// `head` and what follows it (FX-16).
    Head(&'a str),
    /// Anything else.
    Condition(&'a str),
}

fn kind(text: &str) -> Kind<'_> {
    if text.is_empty() {
        return Kind::Empty;
    }
    let trimmed = text.trim_ascii();
    let first = trimmed.split_ascii_whitespace().next();
    if first.is_some_and(flags::is_flag) {
        Kind::Flags(trimmed)
    } else if first == Some("head") {
        Kind::Head(trimmed)
    } else {
        Kind::Condition(trimmed)
    }
}

/// Room for the conditions of these texts, each at most one: a list that
/// grows holds three times its size.
fn room<S: AsRef<str>>(texts: &[S]) -> Vec<Condition> {
    let conditions = texts.iter().map(|text| kind(text.as_ref()));
    let count = conditions.filter(|kind| matches!(kind, Kind::Condition(_)));
    Vec::with_capacity(count.count())
}

/// `head n`, n above 0.
fn head(text: &str) -> Result<NonZeroU64, Error> {
    let mut words = text.split_ascii_whitespace().skip(1);
    match (words.next().and_then(number::whole), words.next()) {
        (Some(n), None) => NonZeroU64::new(n),
        _ => None,
    }
    .ok_or_else(|| Error::Head {
        filter: quote(text),
    })
}

/// The filter of a stage other than the reader: conditions, all of which a
/// point must meet (FX-2).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StageFilter {
    conditions: Vec<Condition>,
}

impl StageFilter {
    /// Parses the texts of a filter. An empty text is no condition.
    ///
    /// # Errors
    ///
    /// Those of [`Condition::parse`]; flags and `head n`, which only the
    /// reader takes and which lasR ignores elsewhere (FX-5, FX-16; V9, V61).
    pub fn parse<S: AsRef<str>>(texts: &[S]) -> Result<Self, Error> {
        let mut conditions = room(texts);
        for text in texts {
            match kind(text.as_ref()) {
                Kind::Empty => {}
                Kind::Condition(text) => conditions.push(Condition::parse(text)?),
                Kind::Flags(text) => {
                    let flag = text.split_ascii_whitespace().next().unwrap_or(text);
                    return Err(Error::FlagOnStage { flag: quote(flag) });
                }
                Kind::Head(text) => {
                    return Err(Error::HeadOnStage {
                        filter: quote(text),
                    });
                }
            }
        }
        Ok(Self { conditions })
    }

    /// Whether it keeps every point.
    pub fn is_empty(&self) -> bool {
        self.conditions.is_empty()
    }

    /// The conditions, in the order given.
    pub fn conditions(&self) -> &[Condition] {
        &self.conditions
    }

    /// The names of the attributes it reads, each once: those that a read
    /// must select.
    pub fn attributes(&self) -> Vec<String> {
        names(self.conditions.iter().map(Condition::operand))
    }

    /// The attributes that read as 0 on clouds of this schema, to warn of
    /// (DM-6).
    pub fn unread(&self, schema: &Schema) -> Vec<Unread> {
        unread(&self.attributes(), schema)
    }

    /// The points of a cloud that meet every condition. Points that a stage
    /// removed or that are buffer points are tested as the others.
    pub fn evaluate(&self, cloud: &PointCloud) -> Mask {
        let mut mask = Mask::all(cloud.len());
        for condition in &self.conditions {
            condition.apply(cloud, &mut mask);
        }
        mask
    }

    /// The texts of an equal filter, with canonical names.
    pub fn texts(&self) -> Vec<String> {
        self.conditions.iter().map(Condition::to_string).collect()
    }
}

/// The filter of the reader: conditions and flags, all of which a point must
/// meet, a depth limit for octree sources, and `head n`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReaderFilter {
    conditions: Vec<Condition>,
    flags: Flags,
    head: Option<NonZeroU64>,
}

impl ReaderFilter {
    /// Parses the texts of the filter of a reader. The flags of several
    /// texts are read as those of one, as in lasR.
    ///
    /// # Errors
    ///
    /// Those of [`Condition::parse`]; a flag that is not supported or whose
    /// arguments are wrong (FX-7 to FX-9); `head` followed by anything but a
    /// whole number above 0 (FX-16); `head n` or `-depth` given twice, of
    /// which lasR takes the last (V151, D124).
    pub fn parse<S: AsRef<str>>(texts: &[S]) -> Result<Self, Error> {
        let mut filter = Self {
            conditions: room(texts),
            ..Self::default()
        };
        for text in texts {
            match kind(text.as_ref()) {
                Kind::Empty => {}
                Kind::Condition(text) => filter.conditions.push(Condition::parse(text)?),
                Kind::Flags(text) => filter.flags.parse(text)?,
                Kind::Head(text) => {
                    if filter.head.replace(head(text)?).is_some() {
                        return Err(Error::Repeated { what: "head n" });
                    }
                }
            }
        }
        Ok(filter)
    }

    /// Whether it keeps every point. A depth limit is no test of a point.
    pub fn is_empty(&self) -> bool {
        self.conditions.is_empty() && self.flags.tests.is_empty() && self.head.is_none()
    }

    /// The depth limit of `-depth N` (FX-6, IO-35).
    pub fn depth(&self) -> Option<u32> {
        self.flags.depth
    }

    /// The n of `head n` (FX-16).
    pub fn head(&self) -> Option<NonZeroU64> {
        self.head
    }

    /// The names of the attributes it reads, each once: those that a read
    /// must select.
    pub fn attributes(&self) -> Vec<String> {
        let of_flags: Vec<Operand> = self.flags.tests.iter().flat_map(|t| t.operands()).collect();
        names(
            self.conditions
                .iter()
                .map(Condition::operand)
                .chain(&of_flags),
        )
    }

    /// The attributes that read as 0 on clouds of this schema, to warn of
    /// (DM-6).
    pub fn unread(&self, schema: &Schema) -> Vec<Unread> {
        unread(&self.attributes(), schema)
    }

    /// Whether it tests the number of a record in its read unit or its file,
    /// as `-keep_every_nth` does: each batch given to
    /// [`evaluate`](Self::evaluate) must then hold consecutive records, not
    /// points already picked from them, and come with the number of its first
    /// (FX-8, D122).
    pub fn needs_record_numbers(&self) -> bool {
        let is_nth = |test: &flags::FlagTest| matches!(test, flags::FlagTest::KeepEveryNth(_));
        self.flags.tests.iter().any(is_nth)
    }

    /// Whether the points kept depend on those read before them, as with
    /// `head n`: the batches of a chunk must then go through its [`Head`] in
    /// the reading order of FX-16.
    pub fn needs_reading_order(&self) -> bool {
        self.head.is_some()
    }

    /// The points that the tests of a record number keep, those of
    /// `-keep_every_nth`, of points that are the records `records` of one read unit
    /// or file, sorted ranges counted from 0; `None` when there is no such test.
    /// With [`evaluate_picked`](Self::evaluate_picked) it does what
    /// [`evaluate`](Self::evaluate) does in one, for an engine that drops points
    /// between the two: those outside a chunk, whose numbers count all the same
    /// (FX-8, D122).
    pub fn by_number(&self, records: &[Range<u64>]) -> Option<Mask> {
        if !self.needs_record_numbers() {
            return None;
        }
        let count = |r: &Range<u64>| r.end.saturating_sub(r.start) as usize;
        let mut numbers = records.iter().cloned().flatten();
        // Which asks for the points in their order.
        Some(Mask::from_fn(records.iter().map(count).sum(), |_| {
            let number = numbers.next().unwrap_or_default();
            let mut tests = self.flags.tests.iter();
            tests.all(|test| test.keeps_number(number))
        }))
    }

    /// The points of a batch that meet every condition and flag but those of
    /// [`by_number`](Self::by_number): any points, not consecutive ones.
    pub fn evaluate_picked(&self, batch: &PointCloud) -> Mask {
        let mut mask = Mask::all(batch.len());
        for test in &self.flags.tests {
            if !matches!(test, flags::FlagTest::KeepEveryNth(_)) {
                test.apply(batch, 0, &mut mask);
            }
        }
        for condition in &self.conditions {
            condition.apply(batch, &mut mask);
        }
        mask
    }

    /// The points of a batch that meet every condition and flag; `head n` is
    /// applied after, with [`Head::take`]. The points are consecutive records
    /// of one read unit, a COPC node or an EPT tile, or of one LAS or LAZ
    /// file, the first of which is its record `first`, counted from 0 (FX-8,
    /// D122).
    pub fn evaluate(&self, batch: &PointCloud, first: u64) -> Mask {
        let mut mask = Mask::all(batch.len());
        for test in &self.flags.tests {
            test.apply(batch, first, &mut mask);
        }
        for condition in &self.conditions {
            condition.apply(batch, &mut mask);
        }
        mask
    }

    /// The count of `head n` at the start of a chunk (FX-16).
    pub fn start_head(&self) -> Head {
        Head {
            left: self.head.map(NonZeroU64::get),
        }
    }

    /// The texts of an equal filter: the conditions with canonical names,
    /// the flags, the depth limit, `head n`.
    pub fn texts(&self) -> Vec<String> {
        let mut texts: Vec<String> = self.conditions.iter().map(Condition::to_string).collect();
        texts.extend(self.flags.tests.iter().map(ToString::to_string));
        texts.extend(self.flags.depth.map(|n| format!("-depth {n}")));
        texts.extend(self.head.map(|n| format!("head {n}")));
        texts
    }
}

/// How many points `head n` still keeps in a chunk (FX-16). Each chunk has
/// its own, and gives it its batches in reading order: the sources of the
/// chunk in theirs, and the read units of each in theirs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    /// `None` without `head n`.
    left: Option<u64>,
}

impl Head {
    /// Keeps of a batch, whose points that pass the other conditions and
    /// flags and lie in the chunk or its buffer are `mask`, those that are
    /// among the first n of the chunk.
    pub fn take(&mut self, mask: &mut Mask) {
        if let Some(left) = &mut self.left {
            *left -= mask.truncate(*left);
        }
    }

    /// Whether the chunk has its n points, and nothing more need be read.
    pub fn is_done(&self) -> bool {
        self.left == Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lasrust_core::attribute::{Scaling, canonical};

    /// Points of class `i % 3`, Z `i`.
    fn cloud(n: usize) -> PointCloud {
        let mut schema = Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, Scaling::IDENTITY);
        schema.push(canonical::CLASSIFICATION).unwrap();
        let columns = vec![
            vec![0i32; n].into(),
            vec![0i32; n].into(),
            (0..n as i32).collect::<Vec<_>>().into(),
            (0..n).map(|i| (i % 3) as u8).collect::<Vec<_>>().into(),
        ];
        PointCloud::from_columns(schema, columns, vec![0; n]).unwrap()
    }

    #[test]
    fn conditions_are_combined_with_and() {
        let filter = StageFilter::parse(&["Z > 2", "", "class == 1", "Z<9"]).unwrap();
        assert!(filter.evaluate(&cloud(12)).iter().eq([4, 7]));
        assert_eq!(filter.conditions().len(), 3);
        assert_eq!(filter.attributes(), ["Z", "Classification"]);
        assert_eq!(filter.texts(), ["Z > 2", "Classification == 1", "Z < 9"]);
        for none in [&[][..], &[""], &["", ""]] {
            let filter = StageFilter::parse(none).unwrap();
            assert!(filter.is_empty());
            assert_eq!(filter.evaluate(&cloud(5)).count(), 5);
        }
    }

    /// V9 and V61: lasR ignores both.
    #[test]
    fn flags_and_head_are_errors_outside_the_reader() {
        let message = |text: &str| {
            StageFilter::parse(&["Z > 2", text])
                .unwrap_err()
                .to_string()
        };
        for text in ["-keep_first", " -keep_first -keep_last", "-foo", "-depth 3"] {
            let e = message(text);
            let flag = text.trim().split(' ').next().unwrap();
            assert!(
                e.contains(&format!("'{flag}' is a flag of the reader")),
                "{e}"
            );
        }
        for text in ["head 10", " head 5", "head x > 5", "head"] {
            let e = message(text);
            assert!(e.contains("is a filter of the reader"), "{e}");
        }
    }

    /// D124: the advice of a wrong condition, not that of a flag.
    #[test]
    fn a_negative_number_starts_no_flag() {
        for text in ["-5 < Z <= 10", "-.5<Z<10", "-inf < Z & Z < 3", "-5 < Z"] {
            let stage = StageFilter::parse(&[text]).unwrap_err();
            let reader = ReaderFilter::parse(&[text]).unwrap_err();
            assert_eq!(stage, reader, "{text}");
            let e = stage.to_string();
            assert!(
                e.contains("give several conditions as several filters"),
                "{e}"
            );
        }
    }

    #[test]
    fn the_reader_takes_conditions_flags_and_head() {
        let texts = [
            "head 3",
            "Z >= 2",
            "-keep_class 1",
            "z != 4",
            " -keep_class 2 -depth 7",
        ];
        let filter = ReaderFilter::parse(&texts).unwrap();
        assert_eq!(filter.head(), NonZeroU64::new(3));
        assert_eq!(filter.depth(), Some(7));
        assert_eq!(filter.attributes(), ["Z", "Classification"]);
        // Classes 1 and 2: the flags of two texts are read as one text.
        let texts = ["Z >= 2", "Z != 4", "-keep_class 1 2", "-depth 7", "head 3"];
        assert_eq!(filter.texts(), texts);
        assert_eq!(ReaderFilter::parse(&texts).as_ref(), Ok(&filter));
        let cloud = cloud(12);
        let mut mask = filter.evaluate(&cloud, 0);
        assert!(mask.iter().eq([2, 5, 7, 8, 10, 11]));
        let mut head = filter.start_head();
        head.take(&mut mask);
        assert!(mask.iter().eq([2, 5, 7]));
        assert!(head.is_done());
        assert!(!filter.is_empty());
        assert!(ReaderFilter::parse(&["", "-depth 2"]).unwrap().is_empty());
    }

    /// Every flag and every condition of the reader counts, whatever the
    /// texts that hold them; `head n` comes last.
    #[test]
    fn every_test_of_the_reader_is_made() {
        let texts = [
            "-drop_class 0 -drop_z_below 4",
            "Z != 7",
            "-keep_every_nth 2 -drop_z_above 20",
            "Z != 11",
        ];
        let filter = ReaderFilter::parse(&texts).unwrap();
        // Odd Z, not a multiple of 3, from 4 to below 20.
        let all: Vec<usize> = filter.evaluate(&cloud(40), 0).iter().collect();
        assert_eq!(all, [5, 13, 17, 19]);
    }

    /// What a planner needs beyond the attributes.
    #[test]
    fn a_filter_says_what_it_depends_on() {
        for (texts, numbers, order, empty) in [
            (&[][..], false, false, true),
            (&["-depth 3"], false, false, true),
            (&["Z > 2", "-keep_first"], false, false, false),
            (&["-keep_first -keep_every_nth 2"], true, false, false),
            (&["head 5"], false, true, false),
            (&["head 5", "-keep_every_nth 2"], true, true, false),
        ] {
            let filter = ReaderFilter::parse(texts).unwrap();
            assert_eq!(filter.needs_record_numbers(), numbers, "{texts:?}");
            assert_eq!(filter.needs_reading_order(), order, "{texts:?}");
            assert_eq!(filter.is_empty(), empty, "{texts:?}");
        }
    }

    /// FX-16: the batches of a chunk, whatever their sizes, give the points
    /// that one batch of them all gives.
    #[test]
    fn head_keeps_the_first_points_of_a_chunk_whatever_its_batches() {
        let filter = ReaderFilter::parse(&["head 50", "-keep_every_nth 2"]).unwrap();
        let whole = cloud(300);
        let mut expected = filter.evaluate(&whole, 0);
        filter.start_head().take(&mut expected);
        assert!(expected.iter().eq((1..100).step_by(2)));
        for size in [1, 7, 64, 99, 100, 101, 300] {
            let mut head = filter.start_head();
            let mut kept = Vec::new();
            for start in (0..300).step_by(size) {
                if head.is_done() {
                    break;
                }
                let batch = cloud(size.min(300 - start));
                let mut mask = filter.evaluate(&batch, start as u64);
                head.take(&mut mask);
                kept.extend(mask.iter().map(|i| start + i));
            }
            assert!(head.is_done());
            assert_eq!(kept, expected.iter().collect::<Vec<_>>(), "{size}");
        }
        // Fewer points than n, and no `head n`.
        let mut mask = Mask::all(10);
        let mut head = filter.start_head();
        head.take(&mut mask);
        assert_eq!((mask.count(), head.is_done()), (10, false));
        let mut none = ReaderFilter::default().start_head();
        none.take(&mut mask);
        assert_eq!((mask.count(), none.is_done()), (10, false));
    }

    #[test]
    fn what_follows_head_is_a_whole_number_above_0() {
        for (text, n) in [
            ("head 5", 5),
            (" head  5 ", 5),
            ("head\t5", 5),
            // Past 64 bits, as lasR: every point.
            ("head 99999999999999999999999", u64::MAX),
        ] {
            let filter = ReaderFilter::parse(&[text]).unwrap();
            assert_eq!(filter.head(), NonZeroU64::new(n), "{text}");
        }
        for text in [
            "head",
            "head 0",
            "head -1",
            "head +5",
            "head 1.5",
            "head 5 6",
            "head 1e3",
            "head x > 5",
            "head > 5",
        ] {
            let e = ReaderFilter::parse(&[text]).unwrap_err().to_string();
            assert!(e.contains(&format!("'{text}'")), "{e}");
            assert!(e.contains("expected 'head n'"), "{e}");
        }
        for text in ["Head 5", "head5"] {
            let e = ReaderFilter::parse(&[text]).unwrap_err();
            assert!(matches!(e, Error::NoOperator { .. }), "{e}");
        }
        let e = ReaderFilter::parse(&["head 5", "head 10"]).unwrap_err();
        assert_eq!(e, Error::Repeated { what: "head n" });
    }

    #[test]
    fn attributes_that_are_not_there_are_told_each_once() {
        let filter =
            ReaderFilter::parse(&["foo > -1", "|foo| < 2", "Z > 1", "-keep_first"]).unwrap();
        let cloud = cloud(5);
        let unread: Vec<String> = filter
            .unread(cloud.schema())
            .into_iter()
            .map(|u| u.attribute)
            .collect();
        assert_eq!(unread, ["foo", "ReturnNumber"]);
        // Return number 0: a first return, as in LASlib.
        assert!(filter.evaluate(&cloud, 0).iter().eq([2, 3, 4]));
    }

    /// By number first and then the rest, on what is left, is the same as at once,
    /// for the points of several ranges of records too (FX-8).
    #[test]
    fn the_number_of_a_record_can_be_tested_apart() {
        let filter = ReaderFilter::parse(&["Z > 2", "-keep_every_nth 3", "-keep_class 1"]);
        let filter = filter.unwrap();
        let cloud = cloud(40);
        for first in [0, 1, 100] {
            let numbers = filter.by_number(&[first..first + 15, first + 15..first + 40]);
            let mut mask = numbers.unwrap();
            mask.and(&filter.evaluate_picked(&cloud));
            assert_eq!(mask, filter.evaluate(&cloud, first));
        }
        let apart = filter.by_number(&[3..5, 7..7, 10..13]).unwrap();
        // The records 3, 4, 10, 11 and 12, the third of three among them being 11.
        assert!(apart.iter().eq([3]), "{apart:?}");
        assert_eq!(
            ReaderFilter::default().by_number(std::slice::from_ref(&(0..4))),
            None
        );
        let others = ReaderFilter::parse(&["-keep_class 1", "head 3"]).unwrap();
        assert_eq!(others.by_number(std::slice::from_ref(&(0..4))), None);
    }
}
