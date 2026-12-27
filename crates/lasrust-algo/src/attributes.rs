//! What the stages that change attributes do to a point cloud: setting the
//! values of one, adding and removing them (ST-4 to ST-7).
//!
//! What such a stage does is found in two steps, so that the first can be done
//! for the schema of every source before anything is read (EN-10):
//!
//! 1. [`plan_edit`], [`plan_add`], [`plan_remove`], [`plan_keep`],
//!    [`plan_add_rgb`] and [`plan_remove_rgb`] look at a schema alone. Each
//!    gives the [`Change`] that the stage makes, or says why it cannot be made;
//! 2. [`Change::apply`] makes it to a cloud of that schema, and
//!    [`edit_attribute`] writes the values.
//!
//! [`Change::apply_to_schema`] gives the schema that the next stage sees. A
//! change also tells a writer which attributes were written and which are
//! gone.
//!
//! The rules are those of `src/LASRstages/addattribute.cpp`, `edit.cpp` and
//! `addrgb.h`, of `src/LASRcore/PointCloud.cpp` and of the
//! `AttributeAccessor::write` of `src/LASRreaders/PointSchema.cpp` of lasR at
//! `c16f7aa9` (GPL-3.0, `THIRD_PARTY.md`), but where section 12 of the
//! specification says otherwise (V17, V38).

use std::collections::HashSet;
use std::fmt;

use lasrust_core::alias::{ALIASES, canonical_of_alias};
use lasrust_core::attribute::canonical;
use lasrust_core::attribute::{Scaling, StorageType};
use lasrust_core::{Attribute, AttributeId, Error as CoreError, PointCloud, Schema, ValuesMut};

use crate::error::quote;
use crate::mask::Mask;
use crate::operand::Unread;

/// Whether every extra-bytes descriptor of a source was read (D166).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Descriptors {
    /// The schema names every attribute of the source.
    #[default]
    AllRead,
    /// Descriptors beyond the limit were left, and what they describe is
    /// carried as bytes without a name: an attribute that the schema does not
    /// have may be one of them.
    SomeLeft,
}

/// Why a stage cannot do to an attribute what it is asked.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AttributeError {
    /// The attribute to edit is not there (ST-4).
    Missing {
        /// Its name.
        name: String,
    },
    /// An attribute is not there, and may be one whose descriptor was not
    /// read (D166).
    MayBeLeft {
        /// Its name.
        name: String,
    },
    /// The attribute to edit is of opaque bytes, which have no value (DM-3).
    Opaque {
        /// Its name.
        name: String,
    },
    /// The attribute that is to take the values of `transform_with` is X or Y (ST-13).
    Coordinate {
        /// Its name.
        name: String,
    },
    /// The attribute that is to take the values of `transform_with` is of a type that
    /// does not (ST-13).
    NoHeight {
        /// Its name.
        name: String,
    },
    /// The name of the attribute to add means another one (DM-5).
    Alias {
        /// The name.
        name: String,
        /// The attribute it means.
        canonical: &'static str,
    },
    /// The attribute to add is there, and is defined otherwise (ST-5).
    Conflict {
        /// Its name.
        name: String,
        /// What differs, in words.
        differs: &'static str,
    },
}

impl fmt::Display for AttributeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing { name } => {
                write!(f, "the points have no attribute '{}'", quote(name))
            }
            Self::MayBeLeft { name } => write!(
                f,
                "no attribute '{}' was read, but the source describes more extra-bytes \
                 attributes than are read, and it may be one of those left out",
                quote(name)
            ),
            Self::Opaque { name } => write!(
                f,
                "the attribute '{}' holds bytes that have no value, and cannot be set",
                quote(name)
            ),
            Self::Coordinate { name } => {
                write!(f, "it cannot store its values in the coordinate {name}")
            }
            Self::NoHeight { name } => write!(
                f,
                "it cannot store its values in the attribute '{}': its type must be 'int' or \
                 'double'",
                quote(name)
            ),
            Self::Alias { name, canonical } => write!(
                f,
                "'{}' cannot be the name of a new attribute: it means '{canonical}'",
                quote(name)
            ),
            Self::Conflict { name, differs } => {
                let name = quote(name);
                write!(
                    f,
                    "the points already have an attribute '{name}' with another {differs}: give \
                     the new one another name, or remove '{name}' first"
                )
            }
        }
    }
}

impl std::error::Error for AttributeError {}

/// What a stage does to the attributes of the points.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    /// The attributes, flags included, whose values it writes: what a source
    /// says of them, such as the least and the greatest value, no longer holds.
    pub written: Vec<String>,
    /// Whether it writes them for every point; `false` when a condition leaves
    /// some, whose values are those of the source. Without meaning when it
    /// writes none.
    pub every_point: bool,
    /// The attributes it adds, full of 0.
    pub added: Vec<Attribute>,
    /// The attributes and the flags it removes, those only that were there.
    pub removed: Vec<String>,
    /// The attribute that gets another scale and offset, of type `i32`, whose values stay
    /// what they are.
    pub scaled: Option<(String, Scaling)>,
}

impl Change {
    /// Whether nothing is changed.
    pub fn is_empty(&self) -> bool {
        self.written.is_empty()
            && self.added.is_empty()
            && self.removed.is_empty()
            && self.scaled.is_none()
    }

    /// Adds and removes the attributes in the schema it was planned on, which
    /// gives that of the points after the stage.
    ///
    /// # Errors
    ///
    /// When the schema is another, and has an attribute to add.
    pub fn apply_to_schema(&self, schema: &mut Schema) -> Result<(), CoreError> {
        if !self.removed.is_empty() {
            let removed = self.removed();
            schema.retain(|name| !removed.contains(name));
        }
        for attribute in &self.added {
            schema.push(attribute.clone())?;
        }
        if let Some((name, scaling)) = &self.scaled
            && let Some(AttributeId::Column(index)) = schema.find(name)
        {
            schema.set_scaling(index, *scaling);
        }
        Ok(())
    }

    /// Adds and removes the attributes of a cloud whose schema it was planned
    /// on. The values that [`written`](Self::written) names are not its
    /// business ([`edit_attribute`]).
    ///
    /// # Errors
    ///
    /// Those of [`apply_to_schema`](Self::apply_to_schema).
    pub fn apply(&self, cloud: &mut PointCloud) -> Result<(), CoreError> {
        if !self.removed.is_empty() {
            let removed = self.removed();
            cloud.retain_attributes(|name| !removed.contains(name));
        }
        for attribute in &self.added {
            cloud.add_attribute(attribute.clone())?;
        }
        if let Some((name, scaling)) = &self.scaled
            && let Some(AttributeId::Column(index)) = cloud.schema().find(name)
        {
            let before = cloud.schema().attributes()[index].scaling();
            if let ValuesMut::I32(values) = cloud.values_mut(index) {
                for value in values.iter_mut().filter(|value| **value != 0) {
                    let of_value = before.coordinate(*value) - scaling.offset();
                    // The conversion clamps.
                    *value = (of_value / scaling.scale()).round() as i32;
                }
            }
            cloud.set_scaling(index, *scaling);
        }
        Ok(())
    }

    fn removed(&self) -> HashSet<&str> {
        self.removed.iter().map(String::as_str).collect()
    }
}

/// Whether an attribute that the schema lacks may be one whose descriptor was
/// not read. A built-in attribute is none of these, nor an alias: extra bytes
/// that take such a name are carried under another (DM-3, D34, D120).
pub fn may_be_left(name: &str, descriptors: Descriptors) -> bool {
    let is_built_in = || {
        canonical_of_alias(name).is_some()
            || name == canonical::SCANNER_CHANNEL.name()
            || ALIASES.iter().any(|(canonical, _)| *canonical == name)
    };
    descriptors == Descriptors::SomeLeft && !is_built_in()
}

fn refuse_left(
    name: &str,
    schema: &Schema,
    descriptors: Descriptors,
) -> Result<(), AttributeError> {
    if schema.find(name).is_none() && may_be_left(name, descriptors) {
        return Err(AttributeError::MayBeLeft { name: name.into() });
    }
    Ok(())
}

/// The attributes that a filter or metrics read as 0, to warn of (DM-6), given
/// what [`StageFilter::unread`](crate::StageFilter::unread) and the like found.
///
/// # Errors
///
/// [`AttributeError::MayBeLeft`] for one that may be there without having been
/// read (D166): its 0 would be wrong.
pub fn reads_as_0(
    unread: Vec<Unread>,
    descriptors: Descriptors,
) -> Result<Vec<Unread>, AttributeError> {
    let left = unread
        .iter()
        .find(|u| !u.opaque && may_be_left(&u.attribute, descriptors));
    match left {
        Some(unread) => Err(AttributeError::MayBeLeft {
            name: unread.attribute.clone(),
        }),
        None => Ok(unread),
    }
}

/// The change of an `edit_attribute` of the attribute of this exact name
/// (ST-4), `every_point` telling whether it has no condition.
///
/// # Errors
///
/// The attribute is not there, or holds opaque bytes.
pub fn plan_edit(
    schema: &Schema,
    name: &str,
    every_point: bool,
    descriptors: Descriptors,
) -> Result<Change, AttributeError> {
    refuse_left(name, schema, descriptors)?;
    match schema.find(name) {
        None => Err(AttributeError::Missing { name: name.into() }),
        Some(AttributeId::Column(i)) if !schema.attributes()[i].storage().is_numeric() => {
            Err(AttributeError::Opaque { name: name.into() })
        }
        Some(_) => Ok(Change {
            written: vec![name.into()],
            every_point,
            ..Change::default()
        }),
    }
}

/// The change of a `transform_with` that stores the values of a raster or a triangulation
/// in the attribute of this exact name (ST-13): one of type `i32` and scale 1 gets the
/// scale of Z, as in lasR.
///
/// # Errors
///
/// The attribute is not there, is X or Y, or is of another type than `i32` and `f64`.
pub fn plan_store(
    schema: &Schema,
    name: &str,
    descriptors: Descriptors,
) -> Result<Change, AttributeError> {
    refuse_left(name, schema, descriptors)?;
    let index = match schema.find(name) {
        None => return Err(AttributeError::Missing { name: name.into() }),
        Some(AttributeId::Column(0 | 1)) => {
            return Err(AttributeError::Coordinate { name: name.into() });
        }
        Some(AttributeId::Column(index)) => Some(index),
        Some(AttributeId::Flag(_)) => None,
    };
    let attribute = index.map(|index| &schema.attributes()[index]);
    let attribute = attribute
        .filter(|of| matches!(of.storage(), StorageType::I32 | StorageType::F64))
        .ok_or_else(|| AttributeError::NoHeight { name: name.into() })?;
    let (scaling, of_z) = (attribute.scaling(), schema.coordinates()[2]);
    let is_other = index != Some(2)
        && attribute.storage() == StorageType::I32
        && scaling.scale() == 1.0
        && of_z.scale() != 1.0;
    // Both were a scale and an offset before.
    let scaled = Scaling::new(of_z.scale(), scaling.offset());
    Ok(Change {
        written: vec![name.into()],
        scaled: scaled.ok().filter(|_| is_other).map(|s| (name.into(), s)),
        ..Change::default()
    })
}

/// The change of an `add_attribute` (ST-5): none when the points have the
/// attribute, defined alike.
///
/// # Errors
///
/// The name is an alias, or that of an attribute with another type, scale,
/// offset or description, or of a flag.
pub fn plan_add(
    schema: &Schema,
    attribute: &Attribute,
    descriptors: Descriptors,
) -> Result<Change, AttributeError> {
    let name = attribute.name();
    if let Some(canonical) = canonical_of_alias(name) {
        return Err(AttributeError::Alias {
            name: name.into(),
            canonical,
        });
    }
    refuse_left(name, schema, descriptors)?;
    let differs = match schema.find(name) {
        None => {
            return Ok(Change {
                added: vec![attribute.clone()],
                ..Change::default()
            });
        }
        Some(AttributeId::Flag(_)) => Some("type"),
        Some(AttributeId::Column(i)) => {
            let there = &schema.attributes()[i];
            if there.storage() != attribute.storage() {
                Some("type")
            } else if there.scaling().scale() != attribute.scaling().scale() {
                Some("scale")
            } else if there.scaling().offset() != attribute.scaling().offset() {
                Some("offset")
            } else if there.description() != attribute.description() {
                Some("description")
            } else {
                None
            }
        }
    };
    match differs {
        Some(differs) => Err(AttributeError::Conflict {
            name: name.into(),
            differs,
        }),
        None => Ok(Change::default()),
    }
}

/// The change of a stage that gives points attributes with values of its own: it adds
/// those that are not there, as an `add_attribute` does (ST-5), and writes over the
/// others, for the points that it is about.
///
/// # Errors
///
/// Those of [`plan_add`].
pub fn plan_give(
    schema: &Schema,
    attributes: &[Attribute],
    every_point: bool,
    descriptors: Descriptors,
) -> Result<Change, AttributeError> {
    let mut all = Change {
        every_point,
        ..Change::default()
    };
    for attribute in attributes {
        let change = plan_add(schema, attribute, descriptors)?;
        if change.added.is_empty() {
            all.written.push(attribute.name().to_owned());
        }
        all.added.extend(change.added);
    }
    Ok(all)
}

/// The change of a `remove_attribute(s)` (ST-6). A name that the points do not
/// have is passed over; `X`, `Y` and `Z`, which the model of a pipeline
/// refuses, too.
///
/// # Errors
///
/// [`AttributeError::MayBeLeft`]: the attribute would stay in a file that is
/// written.
pub fn plan_remove<S: AsRef<str>>(
    schema: &Schema,
    names: &[S],
    descriptors: Descriptors,
) -> Result<Change, AttributeError> {
    let names: HashSet<&str> = names.iter().map(AsRef::as_ref).collect();
    refuse_any_left(&names, schema, descriptors)?;
    Ok(removal(schema, |name| names.contains(name)))
}

/// The change of a `keep_attributes`: every attribute and every flag goes but
/// `X`, `Y`, `Z` and those named (ST-6).
///
/// # Errors
///
/// [`AttributeError::MayBeLeft`]: the attribute could not be kept.
pub fn plan_keep<S: AsRef<str>>(
    schema: &Schema,
    names: &[S],
    descriptors: Descriptors,
) -> Result<Change, AttributeError> {
    let names: HashSet<&str> = names.iter().map(AsRef::as_ref).collect();
    refuse_any_left(&names, schema, descriptors)?;
    Ok(removal(schema, |name| !names.contains(name)))
}

fn refuse_any_left(
    names: &HashSet<&str>,
    schema: &Schema,
    descriptors: Descriptors,
) -> Result<(), AttributeError> {
    let mut names: Vec<&str> = names.iter().copied().collect();
    // The same one is named in every run.
    names.sort_unstable();
    names
        .iter()
        .try_for_each(|name| refuse_left(name, schema, descriptors))
}

/// The removal of the attributes and the flags of a schema whose names `goes`
/// takes. The coordinates stay (DM-7).
fn removal(schema: &Schema, goes: impl Fn(&str) -> bool) -> Change {
    let attributes = schema.attributes()[3..].iter().map(Attribute::name);
    let names = attributes.chain(schema.flags().map(|flag| flag.name()));
    Change {
        removed: names.filter(|name| goes(name)).map(str::to_owned).collect(),
        ..Change::default()
    }
}

/// The change of an `add_rgb` (ST-7, V38): those of `R`, `G` and `B` that are
/// not there.
pub fn plan_add_rgb(schema: &Schema) -> Change {
    let mut added = vec![canonical::R, canonical::G, canonical::B];
    added.retain(|attribute| schema.find(attribute.name()).is_none());
    Change {
        added,
        ..Change::default()
    }
}

/// The change of a `remove_rgb`: `R`, `G` and `B` go.
pub fn plan_remove_rgb(schema: &Schema) -> Change {
    removal(schema, |name| matches!(name, "R" | "G" | "B"))
}

/// Sets an attribute of the points of `mask`, of every point without one
/// (ST-4).
///
/// The value is stored unscaled, `(value − offset) / scale`, rounded to the
/// nearest integer, halves away from zero, and clamped to what the storage type
/// holds; an attribute of floating-point type is clamped and not rounded. A flag
/// is set by a value that does not round to 0, and else cleared.
///
/// # Errors
///
/// Those of [`plan_edit`]; nothing is changed then.
///
/// # Panics
///
/// When the mask is not of as many points as the cloud.
pub fn edit_attribute(
    cloud: &mut PointCloud,
    name: &str,
    value: f64,
    mask: Option<&Mask>,
) -> Result<(), AttributeError> {
    if let Some(mask) = mask {
        assert_eq!(mask.len(), cloud.len(), "the mask of another cloud");
    }
    plan_edit(cloud.schema(), name, mask.is_none(), Descriptors::AllRead)?;
    match cloud.schema().find(name) {
        Some(AttributeId::Flag(flag)) => {
            let bit = flag.mask();
            let set = value.round() != 0.0;
            let write = |flags: &mut u8| *flags = *flags & !bit | if set { bit } else { 0 };
            for_each(cloud.flags_mut(), mask, write);
        }
        Some(AttributeId::Column(i)) => {
            let scaling = cloud.schema().attributes()[i].scaling();
            let stored = (value - scaling.offset()) / scaling.scale();
            // The conversion of a float to an integer clamps.
            let whole = stored.round();
            match cloud.values_mut(i) {
                ValuesMut::U8(v) => fill(v, whole as u8, mask),
                ValuesMut::I8(v) => fill(v, whole as i8, mask),
                ValuesMut::U16(v) => fill(v, whole as u16, mask),
                ValuesMut::I16(v) => fill(v, whole as i16, mask),
                ValuesMut::U32(v) => fill(v, whole as u32, mask),
                ValuesMut::I32(v) => fill(v, whole as i32, mask),
                ValuesMut::U64(v) => fill(v, whole as u64, mask),
                ValuesMut::I64(v) => fill(v, whole as i64, mask),
                ValuesMut::F32(v) => {
                    let limit = f64::from(f32::MAX);
                    fill(v, stored.clamp(-limit, limit) as f32, mask);
                }
                ValuesMut::F64(v) => fill(v, stored.clamp(f64::MIN, f64::MAX), mask),
                // Refused by `plan_edit`.
                ValuesMut::Bytes { .. } => {}
            }
        }
        None => {}
    }
    Ok(())
}

fn fill<T: Copy>(values: &mut [T], value: T, mask: Option<&Mask>) {
    for_each(values, mask, |v| *v = value);
}

fn for_each<T>(values: &mut [T], mask: Option<&Mask>, write: impl FnMut(&mut T)) {
    match mask {
        None => values.iter_mut().for_each(write),
        Some(mask) => {
            let mut write = write;
            mask.iter().for_each(|point| write(&mut values[point]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lasrust_core::attribute::{Scaling, StorageType};
    use lasrust_core::flags::{BUFFERED, Flag};
    use std::num::NonZeroU16;

    fn attribute(name: &str, storage: StorageType, scale: f64, offset: f64) -> Attribute {
        let scaling = Scaling::new(scale, offset).unwrap();
        Attribute::new(name.to_owned(), storage, scaling, "d")
    }

    fn schema() -> Schema {
        let mut schema = Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, Scaling::IDENTITY);
        schema.push(canonical::INTENSITY).unwrap();
        schema.push(canonical::R).unwrap();
        let opaque = attribute(
            "raw",
            StorageType::Bytes(NonZeroU16::new(2).unwrap()),
            1.0,
            0.0,
        );
        schema.push(opaque).unwrap();
        schema
            .push(attribute("h", StorageType::I16, 0.1, 5.0))
            .unwrap();
        schema.add_flag(Flag::Withheld).unwrap();
        schema.add_flag(Flag::Synthetic).unwrap();
        schema
    }

    const ALL: Descriptors = Descriptors::AllRead;
    const LEFT: Descriptors = Descriptors::SomeLeft;

    /// The stored value of every point after an edit, as its text.
    fn stored(storage: StorageType, scale: f64, offset: f64, value: f64) -> String {
        let mut cloud = PointCloud::new(
            Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, Scaling::IDENTITY),
            3,
        );
        cloud
            .add_attribute(attribute("a", storage, scale, offset))
            .unwrap();
        let mask = Mask::from_fn(3, |i| i == 1);
        edit_attribute(&mut cloud, "a", value, Some(&mask)).unwrap();
        macro_rules! text {
            ($($variant:ident),*) => {
                match cloud.columns()[3].values() {
                    $(lasrust_core::Values::$variant(v) => {
                        assert_eq!((v[0], v[2]), Default::default());
                        format!("{:?}", v[1])
                    })*
                    other => panic!("{other:?}"),
                }
            };
        }
        text!(U8, I8, U16, I16, U32, I32, U64, I64, F32, F64)
    }

    /// ST-13: an `i32` attribute of scale 1 takes the scale of Z, and keeps its values.
    #[test]
    fn an_attribute_that_stores_heights_takes_the_scale_of_z() {
        use StorageType::*;
        let fine = Scaling::new(0.00025, 10.0).unwrap();
        let with = |of_z, storage, scale, offset| {
            let mut cloud = PointCloud::new(Schema::new(fine, fine, of_z), 2);
            let added = attribute("a", storage, scale, offset);
            cloud.add_attribute(added).unwrap();
            edit_attribute(&mut cloud, "a", 7.0, Some(&Mask::from_fn(2, |i| i == 1))).unwrap();
            let change = plan_store(cloud.schema(), "a", ALL).unwrap();
            assert!(change.added.is_empty() && change.removed.is_empty());
            let mut schema = cloud.schema().clone();
            change.apply_to_schema(&mut schema).unwrap();
            change.apply(&mut cloud).unwrap();
            assert_eq!(&schema, cloud.schema());
            let mut values = [0.0; 2];
            cloud
                .read_f64(AttributeId::Column(3), 0, &mut values)
                .unwrap();
            assert_eq!(values, [offset, 7.0]);
            let scaling = cloud.schema().attributes()[3].scaling();
            (scaling.scale(), scaling.offset())
        };
        assert_eq!(with(fine, I32, 1.0, 0.0), (0.00025, 0.0));
        assert_eq!(with(fine, I32, 1.0, 5.0), (0.00025, 5.0));
        assert_eq!(with(fine, I32, 0.5, 0.0), (0.5, 0.0));
        assert_eq!(with(fine, F64, 1.0, 0.0), (1.0, 0.0));
        assert_eq!(with(Scaling::IDENTITY, I32, 1.0, 0.0), (1.0, 0.0));
    }

    /// ST-13: only Z among the coordinates, and only types that hold heights.
    #[test]
    fn heights_go_to_attributes_that_hold_them() {
        let schema = schema();
        assert!(plan_store(&schema, "Z", ALL).unwrap().scaled.is_none());
        for name in ["X", "Y"] {
            let refused = plan_store(&schema, name, ALL);
            assert!(matches!(refused, Err(AttributeError::Coordinate { .. })));
        }
        for name in ["Intensity", "raw", "h", "Withheld"] {
            let refused = plan_store(&schema, name, ALL);
            assert!(
                matches!(refused, Err(AttributeError::NoHeight { .. })),
                "{name}"
            );
        }
        assert!(matches!(
            plan_store(&schema, "none", ALL),
            Err(AttributeError::Missing { .. })
        ));
    }

    /// ST-4 and V17: unscaled, rounded with halves away from zero, clamped.
    #[test]
    fn an_edit_stores_the_nearest_value_the_type_holds() {
        use StorageType::*;
        for (storage, scale, offset, value, expected) in [
            (U8, 1.0, 0.0, 2.5, "3"),
            (U8, 1.0, 0.0, 2.4, "2"),
            (U8, 1.0, 0.0, 300.0, "255"),
            (U8, 1.0, 0.0, -3.0, "0"),
            (I8, 1.0, 0.0, -2.5, "-3"),
            (I8, 1.0, 0.0, -1e9, "-128"),
            (U16, 1.0, 0.0, 1e5, "65535"),
            (I16, 0.1, 5.0, 6.24, "12"),
            (I16, -0.1, 0.0, 1.0, "-10"),
            (U32, 1.0, 0.0, 1e10, "4294967295"),
            (I32, 0.01, 0.0, 12.345, "1235"),
            (U64, 1.0, 0.0, 1e30, "18446744073709551615"),
            (I64, 1.0, 0.0, -1e30, "-9223372036854775808"),
            (F32, 1.0, 0.0, 0.1, "0.1"),
            (F32, 1.0, 0.0, 1e300, "3.4028235e38"),
            (F32, 1.0, 0.0, -1e300, "-3.4028235e38"),
            (F64, 2.0, 1.0, 2.0, "0.5"),
            (F64, 1e-10, 0.0, 1e300, "1.7976931348623157e308"),
        ] {
            assert_eq!(
                stored(storage, scale, offset, value),
                expected,
                "{storage:?} {value}"
            );
        }
    }

    #[test]
    fn a_flag_is_set_by_any_value_but_0_and_leaves_the_others() {
        for (value, set) in [
            (1.0, true),
            (2.0, true),
            (-1.0, true),
            (0.5, true),
            (0.4, false),
            (0.0, false),
        ] {
            for mask in [None, Some(Mask::from_fn(4, |i| i % 2 == 1))] {
                let mut cloud = PointCloud::new(schema(), 4);
                let before = [
                    !lasrust_core::flags::REMOVED,
                    BUFFERED,
                    0,
                    Flag::Withheld.mask(),
                ];
                cloud.flags_mut().copy_from_slice(&before);
                edit_attribute(&mut cloud, "Withheld", value, mask.as_ref()).unwrap();
                for (i, (&found, before)) in cloud.flags().iter().zip(before).enumerate() {
                    let bit = Flag::Withheld.mask();
                    assert_eq!(found & !bit, before & !bit);
                    let changed = mask.as_ref().is_none_or(|m| m.contains(i));
                    let expected = if changed { set } else { before & bit != 0 };
                    assert_eq!(found & bit != 0, expected, "{value} {i}");
                }
            }
        }
    }

    #[test]
    fn an_edit_needs_an_attribute_that_has_values() {
        let mut cloud = PointCloud::new(schema(), 2);
        let before = cloud.clone();
        // An alias is not read here (DM-5), nor a flag that is not there.
        for name in ["foo", "intensity", "Overlap", ""] {
            let error = edit_attribute(&mut cloud, name, 1.0, None).unwrap_err();
            assert_eq!(error, AttributeError::Missing { name: name.into() });
        }
        let error = edit_attribute(&mut cloud, "raw", 1.0, None).unwrap_err();
        assert_eq!(error, AttributeError::Opaque { name: "raw".into() });
        assert_eq!(cloud, before);
        let change = plan_edit(&schema(), "h", false, ALL).unwrap();
        assert_eq!(
            (&change.written[..], change.every_point),
            (&["h".to_owned()][..], false)
        );
        assert!(
            plan_edit(&schema(), "Withheld", true, ALL)
                .unwrap()
                .every_point
        );
        // Points without any.
        edit_attribute(&mut PointCloud::new(schema(), 0), "h", 1.0, None).unwrap();
    }

    #[test]
    fn an_attribute_is_added_once() {
        let new = attribute("Height", StorageType::F32, 1.0, 0.0);
        let change = plan_add(&schema(), &new, ALL).unwrap();
        let mut cloud = PointCloud::new(schema(), 2);
        change.apply(&mut cloud).unwrap();
        let mut after = schema();
        change.apply_to_schema(&mut after).unwrap();
        assert_eq!(cloud.schema(), &after);
        assert_eq!(after.attributes().last(), Some(&new));
        assert!(plan_add(&after, &new, ALL).unwrap().is_empty());
        // Planned on another schema.
        assert!(change.apply(&mut cloud).is_err());
        assert!(change.apply_to_schema(&mut after).is_err());
        for (other, differs) in [
            (attribute("h", StorageType::I32, 0.1, 5.0), "type"),
            (attribute("h", StorageType::I16, 0.2, 5.0), "scale"),
            (attribute("h", StorageType::I16, 0.1, 0.0), "offset"),
            (
                Attribute::new("h", StorageType::I16, Scaling::new(0.1, 5.0).unwrap(), "e"),
                "description",
            ),
            (attribute("Withheld", StorageType::U8, 1.0, 0.0), "type"),
            (attribute("X", StorageType::F64, 1.0, 0.0), "type"),
            (attribute("raw", StorageType::U16, 1.0, 0.0), "type"),
        ] {
            let name = other.name().to_owned();
            let error = plan_add(&schema(), &other, ALL).unwrap_err();
            let text = error.to_string();
            assert!(
                text.contains(&format!("'{name}' with another {differs}")),
                "{text}"
            );
            assert_eq!(error, AttributeError::Conflict { name, differs });
        }
    }

    /// Whether the attribute it means is there or not, so that no schema has
    /// a name that a condition reads as another.
    #[test]
    fn no_alias_names_a_new_attribute() {
        for (canonical, aliases) in ALIASES {
            for name in aliases {
                let new = attribute(name, StorageType::U8, 1.0, 0.0);
                let error = plan_add(&schema(), &new, ALL).unwrap_err();
                assert!(
                    matches!(error, AttributeError::Alias { canonical: c, .. } if c == canonical)
                );
            }
        }
        // The canonical name of an attribute that the points lack is free.
        assert!(plan_add(&schema(), &canonical::GPS_TIME, ALL).is_ok());
    }

    #[test]
    fn what_is_removed_and_kept() {
        let names = ["Synthetic", "nothing", "h", "h", "X"];
        let change = plan_remove(&schema(), &names, ALL).unwrap();
        assert_eq!(change.removed, ["h", "Synthetic"]);
        let mut cloud = PointCloud::new(schema(), 2);
        cloud
            .flags_mut()
            .fill(Flag::Synthetic.mask() | Flag::Withheld.mask());
        change.apply(&mut cloud).unwrap();
        // V17: one flag alone.
        assert_eq!(cloud.flags(), [Flag::Withheld.mask(); 2]);
        assert!(cloud.schema().find("h").is_none() && cloud.schema().find("X").is_some());

        let change = plan_keep(&schema(), &["R", "Withheld", "nothing"], ALL).unwrap();
        assert_eq!(change.removed, ["Intensity", "raw", "h", "Synthetic"]);
        let none: [&str; 0] = [];
        let change = plan_keep(&schema(), &none, ALL).unwrap();
        let mut bare = schema();
        change.apply_to_schema(&mut bare).unwrap();
        assert_eq!(bare.attributes().len(), 3);
        assert_eq!(bare.flags().count(), 0);
        assert!(plan_keep(&bare, &none, ALL).unwrap().is_empty());
        assert!(plan_remove(&schema(), &none, ALL).unwrap().is_empty());
    }

    #[test]
    fn colours() {
        // R is there, whatever its values.
        let change = plan_add_rgb(&schema());
        assert_eq!(change.added, [canonical::G, canonical::B]);
        let mut coloured = schema();
        change.apply_to_schema(&mut coloured).unwrap();
        assert!(plan_add_rgb(&coloured).is_empty());
        assert_eq!(plan_remove_rgb(&coloured).removed, ["R", "G", "B"]);
        assert_eq!(plan_remove_rgb(&schema()).removed, ["R"]);
    }

    /// D166: an attribute that may be there is not taken for one that is
    /// not.
    #[test]
    fn an_attribute_that_was_not_read_is_an_error_that_says_so() {
        let schema = schema();
        let left = |name: &str| AttributeError::MayBeLeft { name: name.into() };
        let foo = attribute("foo", StorageType::U8, 1.0, 0.0);
        assert_eq!(plan_edit(&schema, "foo", true, LEFT), Err(left("foo")));
        assert_eq!(plan_add(&schema, &foo, LEFT), Err(left("foo")));
        assert_eq!(plan_remove(&schema, &["h", "foo"], LEFT), Err(left("foo")));
        assert_eq!(plan_keep(&schema, &["goo", "foo"], LEFT), Err(left("foo")));
        let text = left("foo").to_string();
        assert!(
            text.contains("'foo'") && text.contains("extra-bytes"),
            "{text}"
        );
        // What is there, and a built-in attribute, cannot be among them.
        assert!(plan_edit(&schema, "h", true, LEFT).is_ok());
        assert!(plan_remove(&schema, &["h", "NIR", "ScannerChannel"], LEFT).is_ok());
        let missing = AttributeError::Missing {
            name: "gpstime".into(),
        };
        assert_eq!(plan_edit(&schema, "gpstime", true, LEFT), Err(missing));

        let unread = |names: &[&str]| -> Vec<Unread> {
            let of = |name: &&str| Unread {
                attribute: name.to_string(),
                opaque: *name == "raw",
            };
            names.iter().map(of).collect()
        };
        let known = unread(&["raw", "Overlap"]);
        assert_eq!(reads_as_0(known.clone(), LEFT), Ok(known));
        let foo = unread(&["raw", "foo"]);
        assert_eq!(reads_as_0(foo.clone(), LEFT), Err(left("foo")));
        assert_eq!(reads_as_0(foo.clone(), ALL), Ok(foo));
    }
}
