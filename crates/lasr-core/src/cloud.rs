//! The point cloud of one chunk (4.2): one column per attribute, the flags
//! column, and what it carries beside its columns (DM-8).

use std::ops::Range;
use std::sync::Arc;

use crate::Error;
use crate::attribute::{Attribute, Scaling};
use crate::column::{Column, Values, ValuesMut};
use crate::crs::Crs;
use crate::flags::{self, Flag};
use crate::places::{self, SourcePlaces};
use crate::record::Record;
use crate::schema::{AttributeId, Schema};
use crate::whose::Whose;

/// The meaning of the GPS times of a LAS file: bit 0 of its global
/// encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GpsTimeType {
    /// GPS week time, bit 0 clear.
    #[default]
    Week,
    /// Adjusted standard GPS time, bit 0 set.
    AdjustedStandard,
}

impl std::fmt::Display for GpsTimeType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Week => "GPS week time",
            Self::AdjustedStandard => "adjusted standard GPS time",
        })
    }
}

/// The header fields of the source that a writer needs to write the points
/// back (DM-8): they are written as read when the plan says so (D16, IO-23).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    /// The GPS time type, as bit 0 of the global encoding gives it.
    pub gps_time_type: GpsTimeType,
    /// Whether the point format of the source has GPS times. When it has
    /// none, the type says nothing of its points, whose times read as 0.
    pub has_gps_times: bool,
    /// Whether the return numbers were made synthetically: bit 3 of the
    /// global encoding, which a file of the points of this source alone
    /// keeps (D68).
    pub synthetic_returns: bool,
    /// The day of the year of the creation date, as in the file.
    pub creation_day: u16,
    /// The year of the creation date, as in the file.
    pub creation_year: u16,
    /// The project identifier (GUID), the 16 bytes of the file.
    pub guid: [u8; 16],
    /// The file source ID.
    pub file_source_id: u16,
    /// Every variable-length and extended record of the source, in file
    /// order, the records that hold the CRS included, shared by the chunks
    /// of the source. A writer passes them through, and puts a record it
    /// rebuilds (projection, extra bytes, LASzip, COPC) in the place of the
    /// record of the source it replaces (IO-23), so it must know where those
    /// were. The [`Crs`] keeps its own copy of the records it was read from.
    pub records: Arc<[Record]>,
}

impl Header {
    /// The encoding of the GPS times of the source, none when its points have
    /// no time. Times of two encodings are not comparable, and a file holds
    /// those of one (IO-27, D137).
    pub fn gps_encoding(&self) -> Option<GpsTimeType> {
        self.has_gps_times.then_some(self.gps_time_type)
    }
}

/// The most points of a cloud, so that the index of each fits in a `u32`
/// (DM-12).
pub const MAX_POINTS: u64 = u32::MAX as u64;

/// That a cloud can hold this many points.
fn check_len(len: usize) -> Result<(), Error> {
    let points = len as u64;
    if points > MAX_POINTS {
        return Err(Error::TooManyPoints { points });
    }
    Ok(())
}

/// The points of one chunk, as one column per attribute (4.2).
///
/// Invariants (DM-7): the schema starts with `X`, `Y` and `Z` as `i32`; there
/// is one column per attribute of [`Schema::attributes`], at the same index
/// and of its storage type; the flags column ([`crate::flags`]) is always
/// present; every column has [`len`](Self::len) values, at most
/// [`MAX_POINTS`] (DM-12). The methods that give mutable access to the values cannot change a length.
#[derive(Clone, Debug, PartialEq)]
pub struct PointCloud {
    schema: Schema,
    columns: Vec<Column>,
    flags: Vec<u8>,
    len: usize,
    crs: Option<Crs>,
    header: Header,
    /// Of as many points as there are.
    places: Option<SourcePlaces>,
    /// Of as many points as there are.
    owners: Option<Vec<Whose>>,
}

/// Mutable access to every column of a cloud at once, for the code that
/// fills them.
#[derive(Debug)]
pub struct PartsMut<'a> {
    /// The columns, in the order of [`Schema::attributes`].
    pub columns: Vec<ValuesMut<'a>>,
    /// The flags column.
    pub flags: &'a mut [u8],
}

/// What a cloud is made of, taken out of it without a copy: for the code that
/// makes another cloud of its columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Parts {
    /// The schema.
    pub schema: Schema,
    /// The columns, in the order of [`Schema::attributes`].
    pub columns: Vec<Column>,
    /// The flags column.
    pub flags: Vec<u8>,
    /// The CRS.
    pub crs: Option<Crs>,
    /// The header fields of the source.
    pub header: Header,
    /// The coordinates that the sources give, when the cloud holds them.
    pub places: Option<SourcePlaces>,
    /// Which chunks own the points, when the cloud holds it.
    pub owners: Option<Vec<Whose>>,
}

impl PointCloud {
    /// Takes the cloud apart, without a copy of its columns.
    pub fn into_parts(self) -> Parts {
        Parts {
            schema: self.schema,
            columns: self.columns,
            flags: self.flags,
            crs: self.crs,
            header: self.header,
            places: self.places,
            owners: self.owners,
        }
    }

    /// A cloud of `len` points whose values are all 0, without CRS and with
    /// default header fields.
    ///
    /// # Panics
    ///
    /// When `len` is above [`MAX_POINTS`] (DM-12).
    pub fn new(schema: Schema, len: usize) -> Self {
        if let Err(error) = check_len(len) {
            panic!("{error}");
        }
        let columns = schema
            .attributes()
            .iter()
            .map(|a| Column::zeros(a.storage(), len))
            .collect();
        Self {
            schema,
            columns,
            flags: vec![0; len],
            len,
            crs: None,
            header: Header::default(),
            places: None,
            owners: None,
        }
    }

    /// A cloud from its columns, one per attribute of the schema in its
    /// order, and its flags column, without CRS and with default header
    /// fields. The columns must match the schema and have the length of the
    /// flags column (DM-7), at most [`MAX_POINTS`] (DM-12).
    pub fn from_columns(
        schema: Schema,
        columns: Vec<Column>,
        flags: Vec<u8>,
    ) -> Result<Self, Error> {
        let attributes = schema.attributes();
        if columns.len() != attributes.len() {
            return Err(Error::ColumnCount {
                expected: attributes.len(),
                found: columns.len(),
            });
        }
        let len = flags.len();
        check_len(len)?;
        for (attribute, column) in attributes.iter().zip(&columns) {
            if column.storage() != attribute.storage() {
                return Err(Error::ColumnStorage {
                    attribute: attribute.name().to_owned(),
                    expected: attribute.storage(),
                    found: column.storage(),
                });
            }
            if column.len() != len {
                return Err(Error::ColumnLength {
                    attribute: attribute.name().to_owned(),
                    expected: len,
                    found: column.len(),
                });
            }
        }
        Ok(Self {
            schema,
            columns,
            flags,
            len,
            crs: None,
            header: Header::default(),
            places: None,
            owners: None,
        })
    }

    /// The number of points.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether the cloud has no point.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The schema.
    pub const fn schema(&self) -> &Schema {
        &self.schema
    }

    /// Gives the coordinates other scales and offsets, for one who has changed what
    /// is stored for them ([`Schema::set_coordinates`]).
    /// The [`source_places`](Self::source_places) go.
    pub fn set_coordinates(&mut self, scalings: [Scaling; 3]) {
        self.places = None;
        self.schema.set_coordinates(scalings);
    }

    /// Gives an attribute that is no coordinate another scale and offset, for one who has
    /// changed what is stored for it ([`Schema::set_scaling`]).
    ///
    /// # Panics
    ///
    /// When `index` is not that of an attribute of the schema, or that of a coordinate.
    pub fn set_scaling(&mut self, index: usize, scaling: Scaling) {
        assert!(index >= 3, "a coordinate");
        self.schema.set_scaling(index, scaling);
    }

    /// The columns, in the order of [`Schema::attributes`].
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// The values of the column of attribute `index`, mutable. With those of X or Y the
    /// [`source_places`](Self::source_places) go: they would be those of other points.
    ///
    /// # Panics
    ///
    /// When `index` is not that of an attribute of the schema.
    pub fn values_mut(&mut self, index: usize) -> ValuesMut<'_> {
        if index < 2 {
            self.places = None;
        }
        self.columns[index].values_mut()
    }

    /// Every column and the flags column, mutable at once. The
    /// [`source_places`](Self::source_places) go: who does not move the points, or moves
    /// their places along, takes them before and gives them back.
    pub fn parts_mut(&mut self) -> PartsMut<'_> {
        self.places = None;
        PartsMut {
            columns: self.columns.iter_mut().map(Column::values_mut).collect(),
            flags: &mut self.flags,
        }
    }

    fn coordinate(&self, index: usize) -> &[i32] {
        match self.columns[index].values() {
            Values::I32(v) => v,
            // The schema makes X, Y and Z i32 and the constructors check the
            // columns against it.
            other => unreachable!("coordinate column of {other:?}"),
        }
    }

    /// The stored X coordinates (DM-13).
    pub fn x(&self) -> &[i32] {
        self.coordinate(0)
    }

    /// The stored Y coordinates (DM-13).
    pub fn y(&self) -> &[i32] {
        self.coordinate(1)
    }

    /// The stored Z coordinates (DM-13).
    pub fn z(&self) -> &[i32] {
        self.coordinate(2)
    }

    /// The flags column ([`crate::flags`]).
    pub fn flags(&self) -> &[u8] {
        &self.flags
    }

    /// The flags column, mutable.
    pub fn flags_mut(&mut self) -> &mut [u8] {
        &mut self.flags
    }

    /// Whether a point is a buffer point of its chunk (DM-8).
    ///
    /// # Panics
    ///
    /// When `point` is not below [`len`](Self::len).
    pub fn is_buffered(&self, point: usize) -> bool {
        self.flags[point] & flags::BUFFERED != 0
    }

    /// Adds an attribute whose values are all 0.
    ///
    /// # Errors
    ///
    /// [`Error::DuplicateAttribute`] when the schema has its name; nothing is
    /// changed then.
    pub fn add_attribute(&mut self, attribute: Attribute) -> Result<(), Error> {
        let storage = attribute.storage();
        self.schema.push(attribute)?;
        self.columns.push(Column::zeros(storage, self.len));
        Ok(())
    }

    /// Adds a flag that no point has, whatever a source that lacks it left in
    /// its bit.
    ///
    /// # Errors
    ///
    /// Those of [`add_attribute`](Self::add_attribute).
    pub fn add_flag(&mut self, flag: Flag) -> Result<(), Error> {
        self.schema.add_flag(flag)?;
        self.clear(flag.mask());
        Ok(())
    }

    /// Removes the attributes and the flags whose name `keep` refuses, as
    /// [`Schema::retain`] does. A flag that is removed is cleared, so that no
    /// point has it (ST-6).
    pub fn retain_attributes(&mut self, keep: impl FnMut(&str) -> bool) {
        let mut schema = self.schema.clone();
        schema.retain(keep);
        let mut attributes = self.schema.attributes().iter();
        self.columns.retain(|_| {
            attributes
                .next()
                .is_some_and(|attribute| schema.find(attribute.name()).is_some())
        });
        let gone = self.schema.flags().filter(|&flag| !schema.has_flag(flag));
        let gone = gone.fold(0, |bits, flag| bits | flag.mask());
        self.schema = schema;
        self.clear(gone);
    }

    /// Clears these bits of the flags column.
    fn clear(&mut self, bits: u8) {
        if bits != 0 {
            self.flags.iter_mut().for_each(|flags| *flags &= !bits);
        }
    }

    /// Replaces the flags column, and each column by what `map` makes of it,
    /// one after the other, so that no more than one column is there twice
    /// (DM-10). The schema, the CRS and the header fields stay. The
    /// [`source_places`](Self::source_places) and the [`owners`](Self::owners) go, since
    /// nothing says which points stay: who removes points takes them before and gives them
    /// back.
    ///
    /// # Errors
    ///
    /// Those of [`from_columns`](Self::from_columns), when a new column has
    /// another storage type or another length than the new flags. The cloud has
    /// no point then, nor when `map` panics.
    pub fn replace_columns(
        &mut self,
        flags: Vec<u8>,
        map: impl FnMut(Column) -> Column,
    ) -> Result<(), Error> {
        let empty = Self::new(self.schema.clone(), 0);
        let old = std::mem::replace(self, empty);
        let columns = old.columns.into_iter().map(map).collect();
        let new = Self::from_columns(old.schema, columns, flags)?;
        *self = Self {
            crs: old.crs,
            header: old.header,
            ..new
        };
        Ok(())
    }

    /// The X and Y of the points as their sources give them, when the cloud holds
    /// them; without, those of the points are the same.
    pub const fn source_places(&self) -> Option<&SourcePlaces> {
        self.places.as_ref()
    }

    /// Takes them out of the cloud.
    pub fn take_source_places(&mut self) -> Option<SourcePlaces> {
        self.places.take()
    }

    /// Gives the cloud the X and Y that the sources give its points.
    ///
    /// # Panics
    ///
    /// When they are of another number of points.
    pub fn set_source_places(&mut self, places: Option<SourcePlaces>) {
        if let Some(places) = &places {
            assert_eq!(places.len(), self.len, "the places of other points");
        }
        self.places = places;
    }

    /// Which chunk owns each point, when the cloud holds it. It goes along with the
    /// points, also when they are moved.
    pub fn owners(&self) -> Option<&[Whose]> {
        self.owners.as_deref()
    }

    /// Takes them out of the cloud.
    pub fn take_owners(&mut self) -> Option<Vec<Whose>> {
        self.owners.take()
    }

    /// Gives the cloud the owners of its points.
    ///
    /// # Panics
    ///
    /// When they are of another number of points.
    pub fn set_owners(&mut self, owners: Option<Vec<Whose>>) {
        if let Some(owners) = &owners {
            assert_eq!(owners.len(), self.len, "the owners of other points");
        }
        self.owners = owners;
    }

    /// Calls `each` with the index of these points and the X and Y that decide on
    /// their cells (DM-29): those of the sources.
    ///
    /// # Panics
    ///
    /// When the range is beyond the cloud.
    #[inline]
    pub fn for_each_place(&self, points: Range<usize>, mut each: impl FnMut(usize, f64, f64)) {
        match &self.places {
            Some(places) => places.for_each(points, each),
            None => {
                let [x, y, _] = self.schema.coordinates();
                let from = points.start;
                let (of_x, of_y) = (&self.x()[points.clone()], &self.y()[points]);
                places::each_of(from, of_x, of_y, [x, y], &mut each);
            }
        }
    }

    /// The CRS (4.7).
    pub const fn crs(&self) -> Option<&Crs> {
        self.crs.as_ref()
    }

    /// Replaces the CRS.
    pub fn set_crs(&mut self, crs: Option<Crs>) {
        self.crs = crs;
    }

    /// The header fields of the source (DM-8).
    pub const fn header(&self) -> &Header {
        &self.header
    }

    /// The header fields of the source, mutable.
    pub fn header_mut(&mut self) -> &mut Header {
        &mut self.header
    }

    /// The values of an attribute for the points `start..start + out.len()`
    /// as `f64`, `offset + scale × stored` (DM-11): one dispatch on the
    /// storage type per call, then one loop of one type. A flag reads as 0
    /// or 1. Algorithms that need a generic attribute call this with blocks
    /// of a few thousand points.
    ///
    /// # Errors
    ///
    /// [`Error::NotNumeric`] for an attribute of opaque bytes.
    ///
    /// # Panics
    ///
    /// When the range is beyond the cloud or the index beyond the schema.
    pub fn read_f64(&self, id: AttributeId, start: usize, out: &mut [f64]) -> Result<(), Error> {
        match id {
            AttributeId::Column(index) => {
                let attribute = &self.schema.attributes()[index];
                if self.columns[index].read_f64(start, attribute.scaling(), out) {
                    Ok(())
                } else {
                    Err(Error::NotNumeric {
                        attribute: attribute.name().to_owned(),
                    })
                }
            }
            AttributeId::Flag(flag) => {
                let bits = &self.flags[start..start + out.len()];
                read_flag(bits, flag, out);
                Ok(())
            }
        }
    }
}

/// The monomorphic loop of a flag: 0 or 1 per point.
fn read_flag(bits: &[u8], flag: Flag, out: &mut [f64]) {
    for (out, &b) in out.iter_mut().zip(bits) {
        *out = f64::from(u8::from(flag.is_set(b)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attribute::canonical::{CLASSIFICATION, GPS_TIME, INTENSITY, SCAN_ANGLE};
    use crate::attribute::{Scaling, StorageType};
    use std::num::NonZeroU16;

    fn schema() -> Schema {
        let mut s = Schema::new(
            Scaling::new(0.01, 500_000.0).unwrap(),
            Scaling::new(0.01, 4_400_000.0).unwrap(),
            Scaling::new(0.01, 0.0).unwrap(),
        );
        s.push(INTENSITY).unwrap();
        s.push(CLASSIFICATION).unwrap();
        s.push(SCAN_ANGLE).unwrap();
        s.push(GPS_TIME).unwrap();
        let width = NonZeroU16::new(3).unwrap();
        s.push(Attribute::new(
            "opaque",
            StorageType::Bytes(width),
            Scaling::IDENTITY,
            "",
        ))
        .unwrap();
        s.add_flag(Flag::Withheld).unwrap();
        s
    }

    #[test]
    fn the_most_points_of_a_cloud() {
        assert_eq!(MAX_POINTS, (1 << 32) - 1);
        check_len(MAX_POINTS as usize).unwrap();
        // On a machine whose addresses are longer.
        if let Ok(len) = usize::try_from(MAX_POINTS + 1) {
            let points = MAX_POINTS + 1;
            assert_eq!(check_len(len), Err(Error::TooManyPoints { points }));
        }
    }

    #[test]
    fn a_new_cloud_has_a_zero_column_per_attribute_and_the_flags() {
        let cloud = PointCloud::new(schema(), 4);
        assert_eq!(cloud.len(), 4);
        assert_eq!(cloud.columns().len(), 8);
        for (a, c) in cloud.schema().attributes().iter().zip(cloud.columns()) {
            assert_eq!(c.storage(), a.storage());
            assert_eq!(c.len(), 4);
        }
        assert_eq!(cloud.x(), [0; 4]);
        assert_eq!(cloud.flags(), [0; 4]);
        assert!(cloud.crs().is_none());
        assert_eq!(cloud.header(), &Header::default());
        assert!(PointCloud::new(schema(), 0).is_empty());
    }

    #[test]
    fn from_columns_checks_the_invariants_of_dm7() {
        let s = schema();
        let width = NonZeroU16::new(3).unwrap();
        let good = || -> Vec<Column> {
            vec![
                vec![1i32, 2].into(),
                vec![3i32, 4].into(),
                vec![5i32, 6].into(),
                vec![7u16, 8].into(),
                vec![2u8, 6].into(),
                vec![-1i16, 30_000].into(),
                vec![0.5f64, 1.5].into(),
                Column::from_bytes(width, vec![1, 2, 3, 4, 5, 6]).unwrap(),
            ]
        };
        let cloud = PointCloud::from_columns(s.clone(), good(), vec![0, flags::BUFFERED]).unwrap();
        assert_eq!(
            (cloud.x(), cloud.y(), cloud.z()),
            (&[1, 2][..], &[3, 4][..], &[5, 6][..])
        );
        assert!(!cloud.is_buffered(0));
        assert!(cloud.is_buffered(1));

        let mut short = good();
        short.pop();
        assert_eq!(
            PointCloud::from_columns(s.clone(), short, vec![0; 2]),
            Err(Error::ColumnCount {
                expected: 8,
                found: 7
            })
        );
        let mut wrong = good();
        wrong[3] = vec![7u32, 8].into();
        assert_eq!(
            PointCloud::from_columns(s.clone(), wrong, vec![0; 2]),
            Err(Error::ColumnStorage {
                attribute: "Intensity".into(),
                expected: StorageType::U16,
                found: StorageType::U32
            })
        );
        let mut long = good();
        long[1] = vec![3i32, 4, 5].into();
        assert_eq!(
            PointCloud::from_columns(s.clone(), long, vec![0; 2]),
            Err(Error::ColumnLength {
                attribute: "Y".into(),
                expected: 2,
                found: 3
            })
        );
        assert_eq!(
            PointCloud::from_columns(s, good(), vec![0; 3]),
            Err(Error::ColumnLength {
                attribute: "X".into(),
                expected: 3,
                found: 2
            })
        );
    }

    #[test]
    fn attributes_and_flags_are_added_and_removed_with_their_values() {
        let mut cloud = PointCloud::new(schema(), 3);
        let bits = Flag::Withheld.mask() | Flag::Overlap.mask() | flags::BUFFERED;
        cloud.flags_mut().fill(bits);
        let ValuesMut::F64(times) = cloud.values_mut(6) else {
            panic!("gpstime")
        };
        times.copy_from_slice(&[1.0, 2.0, 3.0]);
        let height = Attribute::new("Height", StorageType::F32, Scaling::IDENTITY, "");
        cloud.add_attribute(height.clone()).unwrap();
        let before = cloud.clone();
        let duplicate = Err(Error::DuplicateAttribute {
            name: "Height".into(),
        });
        assert_eq!(cloud.add_attribute(height), duplicate);
        assert!(cloud.add_flag(Flag::Withheld).is_err());
        assert_eq!(cloud, before);
        // The bit was set by a source that does not have the flag.
        cloud.add_flag(Flag::Overlap).unwrap();
        assert_eq!(cloud.flags(), [Flag::Withheld.mask() | flags::BUFFERED; 3]);
        cloud.retain_attributes(|name| ["gpstime", "Height", "Overlap"].contains(&name));
        let names: Vec<_> = cloud
            .schema()
            .attributes()
            .iter()
            .map(|a| a.name())
            .collect();
        assert_eq!(names, ["X", "Y", "Z", "gpstime", "Height"]);
        assert_eq!(cloud.columns()[3].get::<f64>().unwrap(), [1.0, 2.0, 3.0]);
        assert_eq!(cloud.columns()[4].get::<f32>().unwrap(), [0.0; 3]);
        assert_eq!(cloud.columns().len(), 5);
        assert_eq!(cloud.flags(), [flags::BUFFERED; 3]);
    }

    #[test]
    fn replacing_the_columns_keeps_what_is_beside_them() {
        let mut cloud = PointCloud::new(schema(), 3);
        cloud.header_mut().file_source_id = 7;
        cloud.set_crs(Some(Crs::from_codes(Some(26917), None)));
        let shorter = |column: Column| Column::zeros(column.storage(), 2);
        cloud.replace_columns(vec![1, 2], shorter).unwrap();
        assert_eq!((cloud.len(), cloud.flags()), (2, &[1, 2][..]));
        assert_eq!(cloud.header().file_source_id, 7);
        assert!(cloud.crs().is_some());
        // A length that does not fit leaves a cloud without points.
        assert!(cloud.replace_columns(vec![0; 3], |c| c).is_err());
        assert!(cloud.is_empty() && cloud.x().is_empty());
        assert_eq!(cloud.schema(), &schema());
    }

    #[test]
    fn mutable_access_keeps_the_lengths() {
        let mut cloud = PointCloud::new(schema(), 3);
        {
            let parts = cloud.parts_mut();
            let mut columns = parts.columns.into_iter();
            let Some(ValuesMut::I32(x)) = columns.next() else {
                panic!("X")
            };
            x.copy_from_slice(&[10, 20, 30]);
            parts.flags[2] = Flag::Withheld.mask() | flags::BUFFERED;
        }
        if let ValuesMut::U16(intensity) = cloud.values_mut(3) {
            intensity[1] = 500;
        }
        assert_eq!(cloud.x(), [10, 20, 30]);
        assert_eq!(cloud.columns()[3].get::<u16>(), Some(&[0u16, 500, 0][..]));
        assert!(cloud.is_buffered(2));
        cloud.flags_mut()[2] &= !flags::BUFFERED;
        assert!(!cloud.is_buffered(2));
        assert!(Flag::Withheld.is_set(cloud.flags()[2]));
    }

    #[test]
    fn the_places_of_the_sources_go_before_those_of_the_points() {
        let mut cloud = PointCloud::new(schema(), 2);
        let places = |cloud: &PointCloud| {
            let mut found = Vec::new();
            cloud.for_each_place(1..2, |i, x, y| found.push((i, x, y)));
            found
        };
        assert_eq!(places(&cloud), [(1, 500_000.0, 4_400_000.0)]);
        let one = [Scaling::IDENTITY; 2];
        cloud.set_source_places(Some(SourcePlaces::new(vec![3, 4], vec![5, 6], one)));
        assert_eq!(places(&cloud), [(1, 4.0, 6.0)]);
        // Whatever can move or reorder the points takes them away, and nothing else.
        let kept = cloud.clone();
        let kept = |change: &mut dyn FnMut(&mut PointCloud)| {
            let mut cloud = kept.clone();
            change(&mut cloud);
            cloud.source_places().is_some()
        };
        assert!(!kept(&mut |c| c
            .replace_columns(vec![0; 2], |c| c)
            .unwrap()));
        assert!(!kept(&mut |c| _ = c.parts_mut()));
        assert!(!kept(&mut |c| c.set_coordinates(c.schema().coordinates())));
        assert!(!kept(&mut |c| _ = c.values_mut(0)));
        assert!(!kept(&mut |c| _ = c.values_mut(1)));
        assert!(kept(&mut |c| _ = c.values_mut(2)));
        assert!(kept(&mut |c| c.flags_mut().fill(0)));
    }

    #[test]
    fn read_f64_converts_any_attribute_in_blocks() {
        let mut cloud = PointCloud::new(schema(), 5);
        {
            let parts = cloud.parts_mut();
            let mut columns = parts.columns;
            if let ValuesMut::I32(x) = &mut columns[0] {
                x.copy_from_slice(&[-1, 0, 1, 150, i32::MAX]);
            }
            if let ValuesMut::I16(angle) = &mut columns[5] {
                angle.copy_from_slice(&[-30_000, -1, 0, 1, 30_000]);
            }
            parts
                .flags
                .copy_from_slice(&[0, 4, 4 | flags::BUFFERED, 0xFF, 0]);
        }
        let s = cloud.schema().clone();
        let mut out = [0.0; 5];
        cloud.read_f64(s.find("X").unwrap(), 0, &mut out).unwrap();
        let x = Scaling::new(0.01, 500_000.0).unwrap();
        assert_eq!(out, [-1, 0, 1, 150, i32::MAX].map(|v| x.coordinate(v)));
        cloud
            .read_f64(s.find("ScanAngle").unwrap(), 0, &mut out)
            .unwrap();
        assert_eq!(out, [-180.0, -0.006, 0.0, 0.006, 180.0]);
        cloud
            .read_f64(s.find("Withheld").unwrap(), 0, &mut out)
            .unwrap();
        assert_eq!(out, [0.0, 1.0, 1.0, 1.0, 0.0]);
        // A flag that the schema lacks reads from its bit all the same.
        let mut two = [0.0; 2];
        cloud
            .read_f64(AttributeId::Flag(Flag::Overlap), 2, &mut two)
            .unwrap();
        assert_eq!(two, [0.0, 1.0]);
        assert_eq!(
            cloud.read_f64(s.find("opaque").unwrap(), 0, &mut two),
            Err(Error::NotNumeric {
                attribute: "opaque".into()
            })
        );
    }

    #[test]
    fn the_cloud_carries_its_crs_and_header() {
        // The records of a source in file order: the key directory of its
        // CRS between two others.
        let keys: Vec<u8> = [1u16, 1, 0, 1, 3072, 0, 1, 26917]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        let records = vec![
            Record::new("LASF_Spec", 4, false, vec![0; 192]),
            Record::new(
                crate::crs::LASF_PROJECTION,
                crate::crs::GEOKEY_DIRECTORY,
                false,
                keys,
            ),
            Record::new("LAStools", 10, false, vec![1]),
        ];
        let mut cloud = PointCloud::new(schema(), 1);
        cloud.set_crs(Crs::from_las_records(&records));
        cloud.header_mut().guid = [7; 16];
        cloud.header_mut().file_source_id = 42;
        cloud.header_mut().gps_time_type = GpsTimeType::AdjustedStandard;
        cloud.header_mut().records = records.clone().into();
        let copy = cloud.clone();
        assert_eq!(copy.crs().unwrap().info().code, Some(26917));
        assert_eq!(copy.header().guid, [7; 16]);
        // Every record, the CRS record in its place; the CRS has its copy.
        assert_eq!(&copy.header().records[..], &records[..]);
        assert_eq!(
            copy.crs().unwrap().source(),
            &crate::crs::CrsSource::GeoKeys(vec![records[1].clone()])
        );
        // The records are shared, not copied, between clouds.
        assert!(Arc::ptr_eq(&copy.header().records, &cloud.header().records));
    }
}
