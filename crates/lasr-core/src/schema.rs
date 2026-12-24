//! The schema of a point cloud: its attributes in order (4.1) and the LAS
//! flags its source has.

use std::collections::HashMap;
use std::fmt;

use crate::Error;
use crate::attribute::{Attribute, Scaling, StorageType, canonical};
use crate::flags::Flag;

/// Where the values of an attribute of a schema are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AttributeId {
    /// The attribute at this index of [`Schema::attributes`], which has a
    /// column of its own at the same index of the point cloud.
    Column(usize),
    /// A flag, one bit of the flags column.
    Flag(Flag),
}

/// The attributes of a point cloud, in order, and the LAS flags it has.
///
/// The first three attributes are always `X`, `Y` and `Z`, stored as `i32`
/// with the scale and offset of the coordinates of the chunk (DM-7, DM-13):
/// the schema holds that scale and offset, and nothing else does. Names are
/// unique among the attributes and the flags, and found in constant time, so
/// that a schema of many attributes is made in time linear in their number.
#[derive(Clone)]
pub struct Schema {
    attributes: Vec<Attribute>,
    flags: u8,
    /// The index of each attribute by its name.
    index: HashMap<String, usize>,
}

/// Two schemas are equal when their attributes and flags are.
impl PartialEq for Schema {
    fn eq(&self, other: &Self) -> bool {
        self.attributes == other.attributes && self.flags == other.flags
    }
}

impl fmt::Debug for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Schema")
            .field("attributes", &self.attributes)
            .field("flags", &self.flags().collect::<Vec<_>>())
            .finish()
    }
}

impl Schema {
    /// A schema with `X`, `Y` and `Z` only, with these scales and offsets,
    /// and no flag.
    pub fn new(x: Scaling, y: Scaling, z: Scaling) -> Self {
        let coordinate = |name: &'static str, scaling, description: &'static str| {
            Attribute::new(name, StorageType::I32, scaling, description)
        };
        let attributes = vec![
            coordinate(canonical::X, x, "X coordinate"),
            coordinate(canonical::Y, y, "Y coordinate"),
            coordinate(canonical::Z, z, "Z coordinate"),
        ];
        let index = attributes
            .iter()
            .enumerate()
            .map(|(i, a)| (a.name().to_owned(), i))
            .collect();
        Self {
            attributes,
            flags: 0,
            index,
        }
    }

    /// Appends an attribute and returns its index. Its name must not be
    /// that of an attribute or a flag of the schema.
    pub fn push(&mut self, attribute: Attribute) -> Result<usize, Error> {
        if self.find(attribute.name()).is_some() {
            return Err(Error::DuplicateAttribute {
                name: attribute.name().to_owned(),
            });
        }
        let i = self.attributes.len();
        self.index.insert(attribute.name().to_owned(), i);
        self.attributes.push(attribute);
        Ok(i)
    }

    /// Adds a flag. Its name must not be that of an attribute or a flag of
    /// the schema.
    pub fn add_flag(&mut self, flag: Flag) -> Result<(), Error> {
        if self.find(flag.name()).is_some() {
            return Err(Error::DuplicateAttribute {
                name: flag.name().to_owned(),
            });
        }
        self.flags |= flag.mask();
        Ok(())
    }

    /// Removes the attributes and the flags whose name `keep` refuses, and
    /// leaves the others in their order. `X`, `Y` and `Z` stay (DM-7): `keep`
    /// is not asked for them.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        for flag in Flag::ALL {
            if self.has_flag(flag) && !keep(flag.name()) {
                self.flags &= !flag.mask();
            }
        }
        let mut place = 0;
        self.attributes.retain(|attribute| {
            place += 1;
            place <= 3 || keep(attribute.name())
        });
        let names = self.attributes.iter().enumerate();
        self.index = names.map(|(i, a)| (a.name().to_owned(), i)).collect();
    }

    /// The attributes that have a column, `X`, `Y` and `Z` first.
    pub fn attributes(&self) -> &[Attribute] {
        &self.attributes
    }

    /// Whether the schema has a flag.
    pub const fn has_flag(&self, flag: Flag) -> bool {
        self.flags & flag.mask() != 0
    }

    /// The flags of the schema, in lasR's order ([`Flag::ALL`]).
    pub fn flags(&self) -> impl Iterator<Item = Flag> + '_ {
        Flag::ALL.into_iter().filter(|&flag| self.has_flag(flag))
    }

    /// Where the attribute of this exact name is. Conditions and metrics,
    /// which accept aliases (DM-5), resolve them first
    /// ([`crate::alias`]).
    pub fn find(&self, name: &str) -> Option<AttributeId> {
        if let Some(&index) = self.index.get(name) {
            return Some(AttributeId::Column(index));
        }
        Flag::from_name(name)
            .filter(|&flag| self.has_flag(flag))
            .map(AttributeId::Flag)
    }

    /// Gives the attribute at a place another scale and offset, as
    /// [`set_coordinates`](Self::set_coordinates) does.
    ///
    /// # Panics
    ///
    /// When there is no such attribute.
    pub fn set_scaling(&mut self, index: usize, scaling: Scaling) {
        self.attributes[index].set_scaling(scaling);
    }

    /// The scales and offsets of `X`, `Y` and `Z` (DM-13).
    pub fn coordinates(&self) -> [Scaling; 3] {
        [
            self.attributes[0].scaling(),
            self.attributes[1].scaling(),
            self.attributes[2].scaling(),
        ]
    }

    /// Gives `X`, `Y` and `Z` other scales and offsets: what was stored with those
    /// before says something else now.
    pub fn set_coordinates(&mut self, scalings: [Scaling; 3]) {
        for (attribute, scaling) in self.attributes.iter_mut().zip(scalings) {
            attribute.set_scaling(scaling);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attribute::canonical::{CLASSIFICATION, INTENSITY};

    fn schema() -> Schema {
        let xy = Scaling::new(0.01, 500_000.0).unwrap();
        let z = Scaling::new(0.001, 0.0).unwrap();
        Schema::new(xy, Scaling::new(0.01, 4_400_000.0).unwrap(), z)
    }

    #[test]
    fn x_y_z_come_first_as_scaled_i32() {
        let s = schema();
        let names: Vec<_> = s.attributes().iter().map(Attribute::name).collect();
        assert_eq!(names, ["X", "Y", "Z"]);
        assert!(
            s.attributes()
                .iter()
                .all(|a| a.storage() == StorageType::I32)
        );
        let [x, y, z] = s.coordinates();
        assert_eq!((x.scale(), x.offset()), (0.01, 500_000.0));
        assert_eq!((y.scale(), y.offset()), (0.01, 4_400_000.0));
        assert_eq!((z.scale(), z.offset()), (0.001, 0.0));
        assert_eq!(s.flags().count(), 0);
    }

    #[test]
    fn names_are_unique_among_attributes_and_flags() {
        let mut s = schema();
        assert_eq!(s.push(INTENSITY), Ok(3));
        assert_eq!(s.push(CLASSIFICATION), Ok(4));
        let duplicate = |name: &str| Error::DuplicateAttribute { name: name.into() };
        assert_eq!(s.push(INTENSITY), Err(duplicate("Intensity")));
        let fake_z = Attribute::new("Z", StorageType::F64, Scaling::IDENTITY, "");
        assert_eq!(s.push(fake_z), Err(duplicate("Z")));
        s.add_flag(Flag::Withheld).unwrap();
        assert_eq!(s.add_flag(Flag::Withheld), Err(duplicate("Withheld")));
        let extra = Attribute::new("Withheld", StorageType::U8, Scaling::IDENTITY, "");
        assert_eq!(s.push(extra.clone()), Err(duplicate("Withheld")));
        // An extra attribute may take the name of a flag the source lacks,
        // and the flag can then not be added.
        let overlap = Attribute::new("Overlap", StorageType::U8, Scaling::IDENTITY, "");
        assert_eq!(s.push(overlap), Ok(5));
        assert_eq!(s.add_flag(Flag::Overlap), Err(duplicate("Overlap")));
    }

    #[test]
    fn retain_leaves_the_coordinates_and_the_order() {
        let mut s = schema();
        for i in 0..5 {
            let a = Attribute::new(format!("a{i}"), StorageType::U8, Scaling::IDENTITY, "");
            s.push(a).unwrap();
        }
        s.add_flag(Flag::Withheld).unwrap();
        s.add_flag(Flag::Synthetic).unwrap();
        s.retain(|name| {
            assert!(!["X", "Y", "Z"].contains(&name));
            ["a1", "a4", "Synthetic"].contains(&name)
        });
        let names: Vec<_> = s.attributes().iter().map(Attribute::name).collect();
        assert_eq!(names, ["X", "Y", "Z", "a1", "a4"]);
        assert!(s.flags().eq([Flag::Synthetic]));
        assert_eq!(s.find("a4"), Some(AttributeId::Column(4)));
        for gone in ["a0", "a2", "Withheld"] {
            assert_eq!(s.find(gone), None, "{gone}");
        }
        // A name that is gone can be taken again.
        s.add_flag(Flag::Withheld).unwrap();
        let a0 = Attribute::new("a0", StorageType::F64, Scaling::IDENTITY, "");
        assert_eq!(s.push(a0), Ok(5));
        s.retain(|_| false);
        assert_eq!(s, schema());
    }

    /// A schema of `n` attributes more than X, Y and Z, each found by its
    /// name through the index.
    fn attributes_found_by_name(n: usize) {
        let mut s = schema();
        for i in 0..n {
            let a = Attribute::new(format!("a{i}"), StorageType::U8, Scaling::IDENTITY, "");
            assert_eq!(s.push(a), Ok(3 + i));
        }
        let last = format!("a{}", n - 1);
        assert_eq!(s.find(&last), Some(AttributeId::Column(n + 2)));
        assert_eq!(s.find("X"), Some(AttributeId::Column(0)));
        let dup = Attribute::new("a7", StorageType::U8, Scaling::IDENTITY, "");
        assert!(s.push(dup).is_err());
        // Equality and Debug come from the attributes and flags alone.
        assert_eq!(s.clone(), s);
        assert_ne!(s, schema());
        assert!(format!("{:?}", schema()).starts_with("Schema { attributes: ["));
    }

    #[test]
    fn attributes_are_found_by_name() {
        attributes_found_by_name(40);
    }

    #[test]
    #[cfg_attr(miri, ignore = "slow under Miri")]
    fn many_attributes_are_found_by_name() {
        attributes_found_by_name(20_000);
    }

    #[test]
    fn find_gives_the_column_or_the_flag_of_an_exact_name() {
        let mut s = schema();
        s.push(INTENSITY).unwrap();
        for flag in [Flag::Synthetic, Flag::EdgeOfFlightline, Flag::Withheld] {
            s.add_flag(flag).unwrap();
        }
        assert_eq!(s.find("X"), Some(AttributeId::Column(0)));
        assert_eq!(s.find("Intensity"), Some(AttributeId::Column(3)));
        assert_eq!(s.find("intensity"), None);
        assert_eq!(s.find("Withheld"), Some(AttributeId::Flag(Flag::Withheld)));
        assert_eq!(s.find("Keypoint"), None);
        assert_eq!(s.find("flags"), None);
        // lasR's order, whatever the order of addition.
        let flags: Vec<_> = s.flags().collect();
        assert_eq!(
            flags,
            [Flag::EdgeOfFlightline, Flag::Synthetic, Flag::Withheld]
        );
    }
}
