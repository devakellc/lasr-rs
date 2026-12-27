//! The attribute that a condition or a metric is about: `name` or `|name|`
//! (FX-3), where a name is an attribute of the schema or an alias of a
//! canonical one (DM-5); and what is told of an attribute that a schema does
//! not have (DM-6).

use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::sync::{Mutex, PoisonError};

use lasrust_core::alias::canonical_of_alias;
use lasrust_core::{AttributeId, PointCloud, Schema};

/// The points converted at once: a multiple of 64, so that a block fills
/// whole words of a mask, and few enough for the `f64` values to stay in the
/// first-level cache.
pub(crate) const BLOCK: usize = 1024;

/// An attribute by its exact name, or its absolute value.
///
/// Its values are those of DM-16, `offset + scale × stored` in `f64`. An
/// attribute that the schema of a cloud does not have reads as 0 there, and
/// so does one of opaque bytes, which has no value: lasR, which does not
/// load the latter, reads 0 as well.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Operand {
    name: String,
    absolute: bool,
}

impl Operand {
    /// The operand of a text: an alias gives its canonical attribute, any
    /// other name is kept as it is. `None` for a text without name.
    pub fn parse(text: &str) -> Option<Self> {
        let inner = text.strip_prefix('|').and_then(|t| t.strip_suffix('|'));
        let name = inner.unwrap_or(text);
        (!name.trim_ascii().is_empty()).then(|| Self {
            name: canonical_of_alias(name).unwrap_or(name).to_owned(),
            absolute: inner.is_some(),
        })
    }

    /// The value of the attribute of exactly this name, which is no alias (DM-5).
    pub fn canonical(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            absolute: false,
        }
    }

    /// The name of the attribute, as a schema has it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the absolute value is meant.
    pub fn is_absolute(&self) -> bool {
        self.absolute
    }

    /// Why the operand reads as 0 on clouds of this schema, if it does.
    pub fn unread(&self, schema: &Schema) -> Option<Unread> {
        let opaque = match schema.find(&self.name) {
            None => false,
            Some(AttributeId::Column(i)) if !schema.attributes()[i].storage().is_numeric() => true,
            Some(_) => return None,
        };
        Some(Unread {
            attribute: self.name.clone(),
            opaque,
        })
    }

    /// The values of single points of a cloud, those that [`read`](Self::read)
    /// gives.
    pub fn of<'c>(&self, cloud: &'c PointCloud) -> ValueOf<'c> {
        ValueOf {
            cloud,
            id: cloud.schema().find(&self.name),
            absolute: self.absolute,
        }
    }

    /// Writes the values of the points `start..start + out.len()` into
    /// `out`.
    ///
    /// # Panics
    ///
    /// When the range is beyond the cloud.
    pub fn read(&self, cloud: &PointCloud, start: usize, out: &mut [f64]) {
        assert!(start + out.len() <= cloud.len(), "points beyond the cloud");
        let found = cloud
            .schema()
            .find(&self.name)
            .is_some_and(|id| cloud.read_f64(id, start, out).is_ok());
        if !found {
            out.fill(0.0);
        } else if self.absolute {
            for v in out {
                *v = v.abs();
            }
        }
    }
}

/// Reads the values of an operand point by point.
#[derive(Clone, Copy, Debug)]
pub struct ValueOf<'c> {
    cloud: &'c PointCloud,
    /// `None` for one that reads as 0.
    id: Option<AttributeId>,
    absolute: bool,
}

impl ValueOf<'_> {
    /// The value of a point.
    ///
    /// # Panics
    ///
    /// When the cloud has no such point.
    #[inline]
    pub fn point(&self, point: usize) -> f64 {
        let mut value = [0.0];
        if let Some(id) = self.id
            && self.cloud.read_f64(id, point, &mut value).is_err()
        {
            // Opaque bytes.
            return 0.0;
        }
        if self.absolute {
            value[0].abs()
        } else {
            value[0]
        }
    }
}

/// `|name|` or `name`, which [`Operand::parse`] reads back.
impl fmt::Display for Operand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.absolute {
            write!(f, "|{}|", self.name)
        } else {
            f.write_str(&self.name)
        }
    }
}

/// The attributes that several operands name, each once, in order.
pub(crate) fn names<'a>(operands: impl IntoIterator<Item = &'a Operand>) -> Vec<String> {
    let mut seen = HashSet::new();
    operands
        .into_iter()
        .filter(|operand| seen.insert(operand.name()))
        .map(|operand| operand.name().to_owned())
        .collect()
}

/// Those of these attributes that read as 0 on clouds of this schema.
pub(crate) fn unread(names: &[String], schema: &Schema) -> Vec<Unread> {
    names
        .iter()
        .filter_map(|name| Operand::canonical(name).unread(schema))
        .collect()
}

/// An attribute that reads as 0 because a schema does not have it, or holds
/// it as opaque bytes, which have no value (DM-6).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Unread {
    /// The name of the attribute.
    pub attribute: String,
    /// Whether the schema has it, as opaque bytes.
    pub opaque: bool,
}

/// The text of the warning of DM-6.
impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = crate::error::quote(&self.attribute);
        if self.opaque {
            write!(
                f,
                "the attribute '{name}' holds bytes that have no value; it reads as 0"
            )
        } else {
            write!(f, "the points have no attribute '{name}'; it reads as 0")
        }
    }
}

/// The attributes that a run has told of, so that it tells once of each
/// (DM-6), whatever the number of chunks, stages and threads.
#[derive(Debug, Default)]
pub struct UnreadOnce(Mutex<BTreeSet<String>>);

impl UnreadOnce {
    /// Whether this is the first time the run meets the attribute.
    pub fn first(&self, unread: &Unread) -> bool {
        let mut told = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        !told.contains(&unread.attribute) && told.insert(unread.attribute.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lasrust_core::alias::ALIASES;
    use lasrust_core::attribute::{Attribute, Scaling, StorageType, canonical};
    use lasrust_core::column::Column;
    use lasrust_core::flags::Flag;
    use std::num::NonZeroU16;

    fn cloud() -> PointCloud {
        let xy = Scaling::new(0.01, 100.0).unwrap();
        let mut schema = Schema::new(xy, xy, Scaling::new(0.5, -1.0).unwrap());
        schema.push(canonical::SCAN_ANGLE).unwrap();
        let width = NonZeroU16::new(2).unwrap();
        let raw = Attribute::extra_bytes("raw", width, None, "").unwrap();
        schema.push(raw).unwrap();
        schema
            .push(Attribute::new(
                "a|b",
                StorageType::U8,
                Scaling::IDENTITY,
                "",
            ))
            .unwrap();
        schema.add_flag(Flag::Withheld).unwrap();
        PointCloud::from_columns(
            schema,
            vec![
                vec![0i32, 1, 2].into(),
                vec![0i32, 1, 2].into(),
                vec![0i32, 1, 6].into(),
                vec![-1000i16, 0, 500].into(),
                Column::from_bytes(width, vec![9; 6]).unwrap(),
                vec![1u8, 2, 3].into(),
            ],
            vec![Flag::Withheld.mask(), 0, 0xFF],
        )
        .unwrap()
    }

    fn values(text: &str) -> Vec<f64> {
        let mut out = vec![f64::NAN; 3];
        Operand::parse(text).unwrap().read(&cloud(), 0, &mut out);
        out
    }

    #[test]
    fn every_alias_names_its_canonical_attribute() {
        for (canonical, aliases) in ALIASES {
            for name in aliases.iter().copied().chain([canonical]) {
                let operand = Operand::parse(name).unwrap();
                assert_eq!((operand.name(), operand.is_absolute()), (canonical, false));
                let operand = Operand::parse(&format!("|{name}|")).unwrap();
                assert_eq!((operand.name(), operand.is_absolute()), (canonical, true));
                assert_eq!(operand.to_string(), format!("|{canonical}|"));
            }
        }
        // Any other name is exact.
        for name in [
            "Z ",
            "INTENSITY",
            "Echo Width",
            "|Z",
            "Z|",
            "ScannerChannel",
        ] {
            assert_eq!(Operand::parse(name).unwrap().name(), name);
        }
        for text in ["", " ", "||", "| |"] {
            assert_eq!(Operand::parse(text), None, "{text:?}");
        }
        assert_eq!(Operand::parse("|").unwrap().name(), "|");
    }

    #[test]
    fn values_are_scaled_and_absolute_after_the_scale() {
        assert_eq!(values("z"), [-1.0, -0.5, 2.0]);
        assert_eq!(values("|z|"), [1.0, 0.5, 2.0]);
        assert_eq!(values("|angle|"), [6.0, 0.0, 3.0]);
        assert_eq!(values("w"), [1.0, 0.0, 1.0]);
        assert_eq!(values("a|b"), [1.0, 2.0, 3.0]);
    }

    #[test]
    fn what_a_schema_does_not_have_reads_as_0_and_is_told_once() {
        let cloud = cloud();
        // Overlap: a flag that the schema lacks, whatever its bit.
        for (name, opaque) in [("foo", false), ("Overlap", false), ("raw", true)] {
            assert_eq!(values(name), [0.0; 3], "{name}");
            let unread = Operand::parse(name).unwrap().unread(cloud.schema());
            let unread = unread.unwrap();
            assert_eq!((&*unread.attribute, unread.opaque), (name, opaque));
            assert!(unread.to_string().contains(&format!("'{name}'")));
        }
        for name in ["Z", "|a|", "Withheld"] {
            let operand = Operand::parse(name).unwrap();
            assert_eq!(operand.unread(cloud.schema()), None);
        }
        let told = UnreadOnce::default();
        let foo = Unread {
            attribute: "foo".into(),
            opaque: false,
        };
        let bar = Unread {
            attribute: "bar".into(),
            opaque: true,
        };
        let count = std::thread::scope(|s| {
            let threads: Vec<_> = (0..8)
                .map(|_| s.spawn(|| usize::from(told.first(&foo)) + usize::from(told.first(&bar))))
                .collect();
            threads
                .into_iter()
                .map(|t| t.join().unwrap())
                .sum::<usize>()
        });
        assert_eq!(count, 2);
    }

    #[test]
    #[should_panic(expected = "points beyond the cloud")]
    fn a_missing_attribute_does_not_hide_a_bad_range() {
        Operand::parse("foo")
            .unwrap()
            .read(&cloud(), 2, &mut [0.0; 2]);
    }
}
