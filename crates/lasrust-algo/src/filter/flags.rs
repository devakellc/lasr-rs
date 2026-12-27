//! The reader flags of LAStools that are supported (FX-5 to FX-9), and the
//! outcome of the others.
//!
//! The arguments of each flag, how flags combine, and the points each keeps
//! are those of `LASfilter::parse` and of the criteria of
//! `src/vendor/LASlib/lasfilter.cpp` of lasR at the reference commit
//! `c16f7aa9`, tag `v0.23` (LGPL-2.1, `THIRD_PARTY.md`), but for the return
//! numbers above 7 (V29), `-keep_every_nth` (FX-8, V42, V153) and texts that
//! LASlib passes over in silence (V9, V151, D124).

use std::fmt;
use std::num::NonZeroU32;

use lasrust_core::attribute::canonical;
use lasrust_core::column::Values;
use lasrust_core::schema::AttributeId;
use lasrust_core::{Flag, PointCloud};

use super::condition::retain;
use crate::error::{Error, quote};
use crate::mask::Mask;
use crate::number;
use crate::operand::Operand;

/// The test of one flag, or of several that LASlib combines into one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FlagTest {
    /// Return number 1, or 0.
    KeepFirst,
    /// A return number that is not below the number of returns.
    KeepLast,
    /// One return.
    KeepSingle,
    /// The classes of these bits.
    KeepClass(u32),
    /// Those of no bit here, above 31 included.
    DropClass(u32),
    /// The return numbers of these bits.
    KeepReturn(u16),
    /// Those of no bit here.
    DropReturn(u16),
    /// From the first to below the second.
    KeepZ(f64, f64),
    /// Not below.
    DropZBelow(f64),
    /// Below.
    DropZAbove(f64),
    DropWithheld,
    DropOverlap,
    /// Both included, in 32 bits; the first is the smaller.
    KeepScanAngle(f32, f32),
    /// Both included.
    KeepIntensity(u16, u16),
    /// Strictly above.
    KeepIntensityAbove(u16),
    /// Any of these.
    KeepPointSource(Vec<u16>),
    /// None of these.
    DropPointSource(Vec<u16>),
    /// Record numbers, counted from 1, that are multiples.
    KeepEveryNth(NonZeroU32),
}

/// The flags of FX-7 and FX-8.
pub(crate) const SUPPORTED: [&str; 18] = [
    "-keep_first",
    "-keep_last",
    "-keep_single",
    "-keep_class",
    "-drop_class",
    "-keep_return",
    "-drop_return",
    "-keep_z",
    "-drop_z_below",
    "-drop_z_above",
    "-drop_withheld",
    "-drop_overlap",
    "-keep_scan_angle",
    "-keep_intensity",
    "-keep_intensity_above",
    "-keep_point_source",
    "-drop_point_source",
    "-keep_every_nth",
];

/// The flags of a reader and the depth limit among them.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Flags {
    /// In the order given, but for those that LASlib combines.
    pub(crate) tests: Vec<FlagTest>,
    /// `-depth N` (FX-6).
    pub(crate) depth: Option<u32>,
}

/// A word that starts a flag; `-5`, `-.5`, `-5x` and `-inf` are arguments.
pub(crate) fn is_flag(word: &str) -> bool {
    let Some(rest) = word.strip_prefix('-') else {
        return false;
    };
    !rest.starts_with(|c: char| c.is_ascii_digit() || c == '.') && number::f64(word).is_none()
}

/// The arguments of a flag that has been read, up to the next flag.
struct Arguments<'a> {
    flag: &'static str,
    /// What the flag takes, in words.
    expected: &'static str,
    words: std::vec::IntoIter<&'a str>,
}

impl<'a> Arguments<'a> {
    fn fault(&self, found: Option<&str>) -> Error {
        Error::FlagArgument {
            flag: self.flag,
            expected: self.expected,
            found: found.map(quote),
        }
    }

    /// The next argument, as `read` reads it.
    fn next<T>(&mut self, read: impl Fn(&'a str) -> Option<T>) -> Result<T, Error> {
        let word = self.words.next().ok_or_else(|| self.fault(None))?;
        read(word).ok_or_else(|| self.fault(Some(word)))
    }

    /// Two arguments.
    fn pair<T>(&mut self, read: impl Fn(&'a str) -> Option<T>) -> Result<(T, T), Error> {
        Ok((self.next(&read)?, self.next(&read)?))
    }

    /// One argument or more.
    fn all<T>(&mut self, read: impl Fn(&'a str) -> Option<T>) -> Result<Vec<T>, Error> {
        let mut all = vec![self.next(&read)?];
        while self.words.len() > 0 {
            all.push(self.next(&read)?);
        }
        Ok(all)
    }

    /// No argument is left: LASlib ignores one it does not know.
    fn done(&mut self) -> Result<(), Error> {
        match self.words.next() {
            None => Ok(()),
            Some(word) => Err(self.fault(Some(word))),
        }
    }
}

/// A whole number of at most `most`.
fn up_to(most: u32) -> impl Fn(&str) -> Option<u32> {
    move |word| {
        let n = u32::try_from(number::whole(word)?).ok()?;
        (n <= most).then_some(n)
    }
}

fn u16_of(word: &str) -> Option<u16> {
    u16::try_from(number::whole(word)?).ok()
}

/// The bits of the numbers `all`, each below 32.
fn bits(all: &[u32]) -> u32 {
    all.iter().fold(0, |bits, n| bits | 1 << n)
}

impl Flags {
    /// Reads the flags of one filter string that starts with `-`, after
    /// those of the strings before it.
    pub(crate) fn parse(&mut self, text: &str) -> Result<(), Error> {
        let mut words = text.split_ascii_whitespace().peekable();
        while let Some(word) = words.next() {
            let mut arguments = Vec::new();
            while let Some(word) = words.next_if(|word| !is_flag(word)) {
                arguments.push(word);
            }
            self.flag(word, arguments)?;
        }
        Ok(())
    }

    fn flag(&mut self, word: &str, arguments: Vec<&str>) -> Result<(), Error> {
        let mut a = Arguments {
            flag: "",
            expected: "no argument",
            words: arguments.into_iter(),
        };
        let known = SUPPORTED.iter().chain(&["-depth"]).find(|f| **f == word);
        let Some(&flag) = known else {
            return Err(Error::UnsupportedFlag {
                flag: quote(word),
                reason: reason(word),
            });
        };
        a.flag = flag;
        let test = match flag {
            "-keep_first" => FlagTest::KeepFirst,
            "-keep_last" => FlagTest::KeepLast,
            "-keep_single" => FlagTest::KeepSingle,
            "-drop_withheld" => FlagTest::DropWithheld,
            "-drop_overlap" => FlagTest::DropOverlap,
            "-keep_class" | "-drop_class" => {
                a.expected = "one class or more, from 0 to 31 (a condition such as \
                              'Classification %in% 40 41' takes any)";
                let classes = bits(&a.all(up_to(31))?);
                if flag == "-keep_class" {
                    FlagTest::KeepClass(classes)
                } else {
                    FlagTest::DropClass(classes)
                }
            }
            "-keep_return" | "-drop_return" => {
                a.expected = "one return number or more, from 0 to 15";
                // Bits 0 to 15.
                let returns = bits(&a.all(up_to(15))?) as u16;
                if flag == "-keep_return" {
                    FlagTest::KeepReturn(returns)
                } else {
                    FlagTest::DropReturn(returns)
                }
            }
            "-keep_z" => {
                a.expected = "two numbers, the lowest Z and the one to stay below";
                let (low, high) = a.pair(number::f64)?;
                FlagTest::KeepZ(low, high)
            }
            "-drop_z_below" => {
                a.expected = "a number";
                FlagTest::DropZBelow(a.next(number::f64)?)
            }
            "-drop_z_above" => {
                a.expected = "a number";
                FlagTest::DropZAbove(a.next(number::f64)?)
            }
            "-keep_scan_angle" => {
                a.expected = "two angles in degrees";
                let (low, high) = a.pair(number::f32)?;
                if high < low {
                    FlagTest::KeepScanAngle(high, low)
                } else {
                    FlagTest::KeepScanAngle(low, high)
                }
            }
            "-keep_intensity" => {
                a.expected = "two whole numbers from 0 to 65535";
                let (low, high) = a.pair(u16_of)?;
                FlagTest::KeepIntensity(low, high)
            }
            "-keep_intensity_above" => {
                a.expected = "a whole number from 0 to 65535";
                FlagTest::KeepIntensityAbove(a.next(u16_of)?)
            }
            "-keep_point_source" | "-drop_point_source" => {
                a.expected = "one source ID or more, from 0 to 65535";
                let mut ids = a.all(u16_of)?;
                ids.sort_unstable();
                ids.dedup();
                if flag == "-keep_point_source" {
                    FlagTest::KeepPointSource(ids)
                } else {
                    FlagTest::DropPointSource(ids)
                }
            }
            "-keep_every_nth" => {
                a.expected = "a whole number above 0";
                let nth = a.next(|w| NonZeroU32::new(up_to(u32::MAX)(w)?))?;
                FlagTest::KeepEveryNth(nth)
            }
            // `-depth`, a limit and no test.
            _ => {
                a.expected = "a depth, a whole number";
                let depth = a.next(up_to(u32::MAX))?;
                a.done()?;
                if self.depth.replace(depth).is_some() {
                    return Err(Error::Repeated { what: "-depth" });
                }
                return Ok(());
            }
        };
        a.done()?;
        self.push(test);
        Ok(())
    }

    /// Adds a test. As in LASlib, classes and return numbers to keep, or to
    /// drop, join those of the test just before when it is of the same flag:
    /// `-keep_class 1 -keep_class 2` keeps both classes, although no point
    /// is of both.
    fn push(&mut self, test: FlagTest) {
        match (self.tests.last_mut(), test) {
            (Some(FlagTest::KeepClass(a)), FlagTest::KeepClass(b))
            | (Some(FlagTest::DropClass(a)), FlagTest::DropClass(b)) => *a |= b,
            (Some(FlagTest::KeepReturn(a)), FlagTest::KeepReturn(b))
            | (Some(FlagTest::DropReturn(a)), FlagTest::DropReturn(b)) => *a |= b,
            (_, test) => self.tests.push(test),
        }
    }
}

/// Why a flag of LAStools that FX-9 names is refused.
fn reason(flag: &str) -> Option<&'static str> {
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| flag.starts_with(p));
    if starts(&["-keep_random", "-drop_random"]) {
        Some("it draws random numbers, and the points kept would change from run to run")
    } else if flag == "-drop_duplicates" || starts(&["-thin_"]) {
        Some("it compares points with each other, and the points kept would depend on the chunks")
    } else if starts(&[
        "-translate_",
        "-scale_",
        "-rotate_",
        "-transform_",
        "-clamp_",
    ]) {
        Some("it changes the points, which a filter does not do")
    } else {
        None
    }
}

fn class_in(classes: u32, class: f64) -> bool {
    class < 32.0 && classes >> (class as u32) & 1 != 0
}

fn return_in(returns: u16, number: f64) -> bool {
    number < 16.0 && returns >> (number as u32) & 1 != 0
}

impl FlagTest {
    /// The attributes it reads.
    pub(crate) fn operands(&self) -> Vec<Operand> {
        let names: &[&str] = match self {
            Self::KeepFirst | Self::KeepReturn(_) | Self::DropReturn(_) => &["ReturnNumber"],
            Self::KeepLast => &["ReturnNumber", "NumberOfReturns"],
            Self::KeepSingle => &["NumberOfReturns"],
            Self::KeepClass(_) | Self::DropClass(_) => &["Classification"],
            Self::KeepZ(..) | Self::DropZBelow(_) | Self::DropZAbove(_) => &[canonical::Z],
            Self::DropWithheld => &[Flag::Withheld.name()],
            Self::DropOverlap => &[Flag::Overlap.name()],
            Self::KeepScanAngle(..) => &["ScanAngle"],
            Self::KeepIntensity(..) | Self::KeepIntensityAbove(_) => &["Intensity"],
            Self::KeepPointSource(_) | Self::DropPointSource(_) => &["PointSourceID"],
            Self::KeepEveryNth(_) => &[],
        };
        names.iter().map(|name| Operand::canonical(name)).collect()
    }

    /// Drops from `mask` the points of `cloud` that the flag drops. The
    /// record of the first point is the number `first` of its source,
    /// counted from 0, and the others follow it.
    pub(crate) fn apply(&self, cloud: &PointCloud, first: u64, mask: &mut Mask) {
        let operands = self.operands();
        let one = || &operands[0];
        match self {
            Self::KeepFirst => keep(cloud, mask, one(), |v| v <= 1.0),
            Self::KeepLast => retain(cloud, mask, [one(), &operands[1]], |[r, n]| r >= n),
            Self::KeepSingle => keep(cloud, mask, one(), |v| v == 1.0),
            Self::KeepClass(bits) => keep(cloud, mask, one(), |v| class_in(*bits, v)),
            Self::DropClass(bits) => keep(cloud, mask, one(), |v| !class_in(*bits, v)),
            Self::KeepReturn(bits) => keep(cloud, mask, one(), |v| return_in(*bits, v)),
            Self::DropReturn(bits) => keep(cloud, mask, one(), |v| !return_in(*bits, v)),
            Self::KeepZ(low, high) => keep(cloud, mask, one(), |v| v >= *low && v < *high),
            Self::DropZBelow(low) => keep(cloud, mask, one(), |v| v >= *low),
            Self::DropZAbove(high) => keep(cloud, mask, one(), |v| v < *high),
            Self::DropWithheld | Self::DropOverlap => keep(cloud, mask, one(), |v| v == 0.0),
            Self::KeepScanAngle(low, high) => scan_angle(cloud, mask, one(), *low, *high),
            Self::KeepIntensity(low, high) => {
                let (low, high) = (f64::from(*low), f64::from(*high));
                keep(cloud, mask, one(), |v| v >= low && v <= high);
            }
            Self::KeepIntensityAbove(low) => {
                let low = f64::from(*low);
                keep(cloud, mask, one(), |v| v > low);
            }
            Self::KeepPointSource(ids) => keep(cloud, mask, one(), |v| has(ids, v)),
            Self::DropPointSource(ids) => keep(cloud, mask, one(), |v| !has(ids, v)),
            Self::KeepEveryNth(_) => {
                mask.and(&Mask::from_fn(cloud.len(), |i| {
                    self.keeps_number(first + i as u64)
                }));
            }
        }
    }

    /// Whether the flag keeps the record of a number, counted from 0: each does
    /// that tests something else.
    pub(crate) fn keeps_number(&self, record: u64) -> bool {
        match self {
            Self::KeepEveryNth(nth) => (record + 1).is_multiple_of(u64::from(nth.get())),
            _ => true,
        }
    }
}

/// Drops the points whose value `test` refuses.
fn keep(cloud: &PointCloud, mask: &mut Mask, operand: &Operand, test: impl Fn(f64) -> bool) {
    retain(cloud, mask, [operand], |[v]| test(v));
}

fn has(ids: &[u16], value: f64) -> bool {
    ids.binary_search_by(|&id| f64::from(id).total_cmp(&value))
        .is_ok()
}

/// The points whose scan angle lies between two angles, both included,
/// computed in 32 bits as LASlib does (`LASpoint::get_scan_angle`): the
/// scale times the stored number, `0.006f × 5` being above `0.03f`.
fn scan_angle(cloud: &PointCloud, mask: &mut Mask, angle: &Operand, low: f32, high: f32) {
    let test = |v: f32| v >= low && v <= high;
    let Some(AttributeId::Column(i)) = cloud.schema().find(angle.name()) else {
        return retain(cloud, mask, [angle], |[v]| test(v as f32));
    };
    let scale = cloud.schema().attributes()[i].scaling().scale() as f32;
    match cloud.columns()[i].values() {
        Values::I8(v) => mask.and(&Mask::from_fn(v.len(), |i| test(scale * f32::from(v[i])))),
        Values::I16(v) => mask.and(&Mask::from_fn(v.len(), |i| test(scale * f32::from(v[i])))),
        _ => retain(cloud, mask, [angle], |[v]| test(v as f32)),
    }
}

/// The flag with its arguments, which [`Flags::parse`] reads back.
impl fmt::Display for FlagTest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn list<T: fmt::Display>(
            f: &mut fmt::Formatter<'_>,
            flag: &str,
            all: impl IntoIterator<Item = T>,
        ) -> fmt::Result {
            f.write_str(flag)?;
            all.into_iter().try_for_each(|n| write!(f, " {n}"))
        }
        let show = number::show;
        let of = |bits: u32| (0..32).filter(move |n| bits >> n & 1 != 0);
        match self {
            Self::KeepFirst => f.write_str("-keep_first"),
            Self::KeepLast => f.write_str("-keep_last"),
            Self::KeepSingle => f.write_str("-keep_single"),
            Self::KeepClass(bits) => list(f, "-keep_class", of(*bits)),
            Self::DropClass(bits) => list(f, "-drop_class", of(*bits)),
            Self::KeepReturn(bits) => list(f, "-keep_return", of(u32::from(*bits))),
            Self::DropReturn(bits) => list(f, "-drop_return", of(u32::from(*bits))),
            Self::KeepZ(low, high) => write!(f, "-keep_z {} {}", show(*low), show(*high)),
            Self::DropZBelow(low) => write!(f, "-drop_z_below {}", show(*low)),
            Self::DropZAbove(high) => write!(f, "-drop_z_above {}", show(*high)),
            Self::DropWithheld => f.write_str("-drop_withheld"),
            Self::DropOverlap => f.write_str("-drop_overlap"),
            Self::KeepScanAngle(low, high) => write!(f, "-keep_scan_angle {low} {high}"),
            Self::KeepIntensity(low, high) => write!(f, "-keep_intensity {low} {high}"),
            Self::KeepIntensityAbove(low) => write!(f, "-keep_intensity_above {low}"),
            Self::KeepPointSource(ids) => list(f, "-keep_point_source", ids),
            Self::DropPointSource(ids) => list(f, "-drop_point_source", ids),
            Self::KeepEveryNth(nth) => write!(f, "-keep_every_nth {nth}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lasrust_core::Column;
    use lasrust_core::attribute::{Attribute, Scaling, canonical};
    use lasrust_core::flags;
    use lasrust_core::schema::Schema;

    /// A point: return number, number of returns, class, Z in centimetres,
    /// intensity, source, raw scan angle, flags.
    type Row = (u8, u8, u8, i32, u16, u16, i16, u8);

    const ROWS: [Row; 8] = [
        (1, 1, 2, 80_000, 0, 1, -1000, 0),
        (1, 2, 1, 80_500, 200, 1, -5, Flag::Withheld.mask()),
        (2, 2, 1, 81_000, 201, 2, 0, Flag::Overlap.mask()),
        (1, 3, 31, 81_000, 400, 3, 5, 0),
        (2, 3, 32, 82_000, 401, 3, 6, flags::BUFFERED),
        (
            3,
            3,
            40,
            79_999,
            65_535,
            65_535,
            1000,
            Flag::Synthetic.mask(),
        ),
        (0, 0, 0, 0, 500, 0, 1001, 0),
        (9, 15, 255, -100, 500, 4, 30_000, 0xFF),
    ];

    fn cloud_of(rows: &[Row], angle: Attribute, angles: Column) -> PointCloud {
        let z = Scaling::new(0.01, 0.0).unwrap();
        let mut schema = Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, z);
        for a in [
            canonical::RETURN_NUMBER,
            canonical::NUMBER_OF_RETURNS,
            canonical::CLASSIFICATION,
            canonical::INTENSITY,
            canonical::POINT_SOURCE_ID,
            angle,
        ] {
            schema.push(a).unwrap();
        }
        for flag in Flag::ALL {
            schema.add_flag(flag).unwrap();
        }
        let columns = vec![
            vec![0i32; rows.len()].into(),
            vec![0i32; rows.len()].into(),
            rows.iter().map(|r| r.3).collect::<Vec<i32>>().into(),
            rows.iter().map(|r| r.0).collect::<Vec<u8>>().into(),
            rows.iter().map(|r| r.1).collect::<Vec<u8>>().into(),
            rows.iter().map(|r| r.2).collect::<Vec<u8>>().into(),
            rows.iter().map(|r| r.4).collect::<Vec<u16>>().into(),
            rows.iter().map(|r| r.5).collect::<Vec<u16>>().into(),
            angles,
        ];
        PointCloud::from_columns(schema, columns, rows.iter().map(|r| r.7).collect()).unwrap()
    }

    fn cloud() -> PointCloud {
        let angles: Vec<i16> = ROWS.iter().map(|r| r.6).collect();
        cloud_of(&ROWS, canonical::SCAN_ANGLE, angles.into())
    }

    /// The cloud that a reader makes of `cloud` for a selection: X, Y, Z and
    /// the attributes and flags of these names.
    fn selected(cloud: &PointCloud, names: &[String]) -> PointCloud {
        let is_named = |name: &str| names.iter().any(|n| n == name);
        let [x, y, z] = cloud.schema().coordinates();
        let mut schema = Schema::new(x, y, z);
        let mut columns = cloud.columns()[..3].to_vec();
        let attributes = cloud.schema().attributes().iter().zip(cloud.columns());
        for (attribute, column) in attributes.skip(3).filter(|(a, _)| is_named(a.name())) {
            schema.push(attribute.clone()).unwrap();
            columns.push(column.clone());
        }
        let mut mask = 0;
        for flag in Flag::ALL.into_iter().filter(|f| is_named(f.name())) {
            schema.add_flag(flag).unwrap();
            mask |= flag.mask();
        }
        let flags = cloud.flags().iter().map(|f| f & mask).collect();
        PointCloud::from_columns(schema, columns, flags).unwrap()
    }

    fn parse(text: &str) -> Result<Flags, Error> {
        let mut flags = Flags::default();
        flags.parse(text).map(|()| flags)
    }

    fn kept_from(text: &str, cloud: &PointCloud, first: u64) -> Vec<usize> {
        let mut mask = Mask::all(cloud.len());
        for test in parse(text).unwrap_or_else(|e| panic!("{e}")).tests {
            test.apply(cloud, first, &mut mask);
        }
        mask.iter().collect()
    }

    /// Every flag of FX-7 and FX-8, at the bounds of its arguments. The
    /// points kept follow the criteria of `lasfilter.cpp`.
    #[test]
    fn every_supported_flag_and_the_points_it_keeps() {
        let table: &[(&str, &[usize])] = &[
            ("-keep_first", &[0, 1, 3, 6]),
            ("-keep_last", &[0, 2, 5, 6]),
            ("-keep_single", &[0]),
            ("-keep_class 1", &[1, 2]),
            ("-keep_class 2 31", &[0, 3]),
            ("-keep_class 0", &[6]),
            ("-drop_class 1", &[0, 3, 4, 5, 6, 7]),
            ("-drop_class 0 1 2 31", &[4, 5, 7]),
            ("-keep_return 1", &[0, 1, 3]),
            ("-keep_return 2 3 9", &[2, 4, 5, 7]),
            ("-drop_return 1", &[2, 4, 5, 6, 7]),
            ("-drop_return 0 1 2 3", &[7]),
            // From 800 to below 810.
            ("-keep_z 800 810", &[0, 1]),
            // Not swapped, unlike a condition.
            ("-keep_z 810 800", &[]),
            ("-drop_z_below 800", &[0, 1, 2, 3, 4]),
            ("-drop_z_below -.5", &[0, 1, 2, 3, 4, 5, 6]),
            ("-drop_z_below -inf", &[0, 1, 2, 3, 4, 5, 6, 7]),
            ("-keep_z -Inf 0", &[7]),
            ("-drop_z_above 810", &[0, 1, 5, 6, 7]),
            ("-drop_withheld", &[0, 2, 3, 4, 5, 6]),
            ("-drop_overlap", &[0, 1, 3, 4, 5, 6]),
            // Both included, and swapped when the first is larger.
            ("-keep_scan_angle -6 6", &[0, 1, 2, 3, 4, 5]),
            ("-keep_scan_angle 6 -6", &[0, 1, 2, 3, 4, 5]),
            ("-keep_scan_angle 0 0", &[2]),
            ("-keep_scan_angle 100 inf", &[7]),
            ("-keep_intensity 200 400", &[1, 2, 3]),
            ("-keep_intensity 400 200", &[]),
            ("-keep_intensity_above 400", &[4, 5, 6, 7]),
            ("-keep_intensity_above 65535", &[]),
            ("-keep_point_source 3", &[3, 4]),
            ("-keep_point_source 65535 1 1", &[0, 1, 5]),
            ("-drop_point_source 3", &[0, 1, 2, 5, 6, 7]),
            ("-drop_point_source 0 1 2 3", &[5, 7]),
            ("-keep_every_nth 3", &[2, 5]),
            ("-keep_every_nth 1", &[0, 1, 2, 3, 4, 5, 6, 7]),
            ("-keep_every_nth 9", &[]),
        ];
        let cloud = cloud();
        for (text, expected) in table {
            assert_eq!(&kept_from(text, &cloud, 0), expected, "{text}");
            // A read that selects what the flag says it reads, and nothing
            // else but the coordinates, gives the same.
            let filter = crate::ReaderFilter::parse(&[text]).unwrap();
            let read = selected(&cloud, &filter.attributes());
            assert_eq!(filter.unread(read.schema()), [], "{text}");
            assert_eq!(&kept_from(text, &read, 0), expected, "{text}: selected");
            let parsed = parse(text).unwrap();
            let shown = parsed.tests[0].to_string();
            assert_eq!(parse(&shown), Ok(parsed), "{text}: {shown}");
        }
        for flag in SUPPORTED {
            let tested = |(text, _): &(&str, &[usize])| text.split(' ').next() == Some(flag);
            assert!(table.iter().any(tested), "{flag} is not tested");
        }
    }

    /// A return number above the number of returns, which some files hold, is
    /// a last return, as in LASlib.
    #[test]
    fn a_return_beyond_the_number_of_returns_is_the_last() {
        let rows = [(3, 2, 1, 0, 0, 0, 0, 0), (1, 2, 1, 0, 0, 0, 0, 0)];
        let cloud = cloud_of(&rows, canonical::SCAN_ANGLE, vec![0i16; 2].into());
        assert_eq!(kept_from("-keep_last", &cloud, 0), [0]);
    }

    /// LASlib compares `0.006f × 5`, which is above `0.03f`; the angle of
    /// whole degrees is exact.
    #[test]
    fn scan_angles_are_compared_in_32_bits() {
        let cloud = cloud();
        assert_eq!(kept_from("-keep_scan_angle -0.03 0.03", &cloud, 0), [2]);
        assert_eq!(
            kept_from("-keep_scan_angle -0.031 0.031", &cloud, 0),
            [1, 2, 3]
        );
        let whole: Vec<i8> = vec![-90, -6, -5, 0, 5, 6, 90, 127];
        let cloud = cloud_of(&ROWS, canonical::SCAN_ANGLE_RANK, whole.into());
        assert_eq!(kept_from("-keep_scan_angle -5 5", &cloud, 0), [2, 3, 4]);
        // An attribute that a stage could have stored otherwise.
        let wide = Attribute::new(
            "ScanAngle",
            lasrust_core::StorageType::F32,
            Scaling::IDENTITY,
            "",
        );
        let angles: Vec<f32> = (0..8).map(|i| i as f32 - 3.5).collect();
        let cloud = cloud_of(&ROWS, wide, angles.into());
        assert_eq!(kept_from("-keep_scan_angle -1.5 0.5", &cloud, 0), [2, 3, 4]);
    }

    #[test]
    fn flags_combine_as_in_laslib() {
        let cloud = cloud();
        for (text, expected) in [
            // The same flag again adds its classes or its returns ...
            ("-keep_class 1 -keep_class 2", &[0, 1, 2][..]),
            ("-keep_return 2 -keep_return 3", &[2, 4, 5]),
            ("-keep_class 1 -depth 3 -keep_class 2", &[0, 1, 2]),
            // ... unless another flag stands between them.
            ("-keep_class 1 -keep_first -keep_class 2", &[]),
            // Two flags for sources: both must hold.
            ("-keep_point_source 1 -keep_point_source 2", &[]),
            ("-drop_class 1 -drop_class 2", &[3, 4, 5, 6, 7]),
            ("-keep_first -drop_z_below 800", &[0, 1, 3]),
            ("  -keep_first\t-keep_last  ", &[0, 6]),
        ] {
            assert_eq!(kept_from(text, &cloud, 0), expected, "{text}");
        }
    }

    /// FX-8: the record number in the source, whatever the flags before it
    /// and wherever the batch starts.
    #[test]
    fn every_nth_counts_the_records_of_the_source() {
        let cloud = cloud();
        assert_eq!(kept_from("-keep_every_nth 3", &cloud, 0), [2, 5]);
        assert_eq!(kept_from("-keep_every_nth 3", &cloud, 1), [1, 4, 7]);
        assert_eq!(
            kept_from("-keep_every_nth 3", &cloud, 6_000_000_000),
            [2, 5]
        );
        for text in [
            "-keep_every_nth 3 -keep_class 1",
            "-keep_class 1 -keep_every_nth 3",
        ] {
            assert_eq!(kept_from(text, &cloud, 0), [2], "{text}");
        }
        assert_eq!(
            kept_from("-keep_every_nth 2 -keep_every_nth 3", &cloud, 0),
            [5]
        );
    }

    #[test]
    fn the_depth_is_no_test() {
        let flags = parse("-keep_first -depth 0").unwrap();
        assert_eq!((flags.tests.len(), flags.depth), (1, Some(0)));
        for text in ["-depth 1 -depth 2", "-depth 3 -depth 3"] {
            let e = parse(text).unwrap_err();
            assert_eq!(e, Error::Repeated { what: "-depth" }, "{text}");
        }
    }

    /// FX-9, and every other flag of LASlib: an error that names the flag.
    #[test]
    fn other_flags_are_errors_that_name_them() {
        for (text, flag, why) in [
            (
                "-keep_random_fraction 0.1",
                "-keep_random_fraction",
                "random",
            ),
            (
                "-drop_random_fraction 0.5",
                "-drop_random_fraction",
                "random",
            ),
            ("-drop_duplicates", "-drop_duplicates", "compares points"),
            ("-thin_with_grid 1", "-thin_with_grid", "compares points"),
            ("-translate_z 10", "-translate_z", "changes the points"),
            ("-scale_z 2", "-scale_z", "changes the points"),
            ("-keep_class 2 -scale_z 2", "-scale_z", "changes the points"),
            ("-keep_z_above 5", "-keep_z_above", ""),
            ("-first_only", "-first_only", ""),
            ("-keep_extended_class 40", "-keep_extended_class", ""),
            ("-filter_or", "-filter_or", ""),
            ("-max_depth 3", "-max_depth", ""),
            ("-keep_frist", "-keep_frist", ""),
            ("-Keep_first", "-Keep_first", ""),
            ("--keep_first", "--keep_first", ""),
            ("-", "-", ""),
            ("-inf", "-inf", ""),
            ("-h", "-h", ""),
        ] {
            let e = parse(text).unwrap_err();
            assert!(
                matches!(&e, Error::UnsupportedFlag { flag: f, .. } if f == flag),
                "{text}: {e:?}"
            );
            let e = e.to_string();
            assert!(e.contains(&format!("'{flag}'")) && e.contains(why), "{e}");
        }
    }

    #[test]
    fn arguments_are_those_the_flag_takes() {
        for (text, flag, found) in [
            ("-keep_first 7", "-keep_first", Some("7")),
            ("-keep_class", "-keep_class", None),
            ("-keep_class -keep_first", "-keep_class", None),
            ("-keep_class x", "-keep_class", Some("x")),
            // lasR reads 2 in both (V151).
            ("-keep_class 2x", "-keep_class", Some("2x")),
            ("-keep_class 2.7", "-keep_class", Some("2.7")),
            ("-keep_class 1 32", "-keep_class", Some("32")),
            ("-drop_class 256", "-drop_class", Some("256")),
            ("-keep_class -1", "-keep_class", Some("-1")),
            ("-keep_return 16", "-keep_return", Some("16")),
            ("-keep_z 800", "-keep_z", None),
            ("-keep_z 800 810 820", "-keep_z", Some("820")),
            ("-keep_z nan 5", "-keep_z", Some("nan")),
            ("-drop_z_below 800m", "-drop_z_below", Some("800m")),
            ("-drop_z_above", "-drop_z_above", None),
            ("-keep_scan_angle 5", "-keep_scan_angle", None),
            ("-keep_scan_angle 5 x", "-keep_scan_angle", Some("x")),
            ("-keep_intensity 5", "-keep_intensity", None),
            ("-keep_intensity 5 65536", "-keep_intensity", Some("65536")),
            (
                "-keep_intensity_above -5",
                "-keep_intensity_above",
                Some("-5"),
            ),
            ("-keep_point_source 1.0", "-keep_point_source", Some("1.0")),
            ("-drop_point_source", "-drop_point_source", None),
            ("-keep_every_nth 0", "-keep_every_nth", Some("0")),
            (
                "-keep_every_nth 4294967296",
                "-keep_every_nth",
                Some("4294967296"),
            ),
            ("-keep_every_nth", "-keep_every_nth", None),
            ("-depth x", "-depth", Some("x")),
            ("-depth -1", "-depth", Some("-1")),
            ("-depth 1 2", "-depth", Some("2")),
            ("-drop_overlap yes", "-drop_overlap", Some("yes")),
        ] {
            match parse(text) {
                Err(Error::FlagArgument {
                    flag: f, found: at, ..
                }) => assert_eq!((f, at.as_deref()), (flag, found), "{text}"),
                other => panic!("{text}: {other:?}"),
            }
        }
        let e = parse("-keep_class 40").unwrap_err().to_string();
        assert!(e.contains("from 0 to 31") && e.contains("%in% 40"), "{e}");
    }
}
