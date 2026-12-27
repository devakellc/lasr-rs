//! Attributes: their storage types (DM-1), the value of a stored number
//! (4.1, DM-13) and the canonical attributes of lasR (DM-2).
//!
//! The six LAS flags are attributes too, but they share one column; they are
//! described in [`crate::flags`].

use std::borrow::Cow;
use std::fmt;
use std::num::NonZeroU16;

use crate::Error;

/// How the values of an attribute are stored (DM-1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StorageType {
    /// Unsigned 8-bit integer.
    U8,
    /// Signed 8-bit integer.
    I8,
    /// Unsigned 16-bit integer.
    U16,
    /// Signed 16-bit integer.
    I16,
    /// Unsigned 32-bit integer.
    U32,
    /// Signed 32-bit integer.
    I32,
    /// Unsigned 64-bit integer.
    U64,
    /// Signed 64-bit integer.
    I64,
    /// 32-bit float.
    F32,
    /// 64-bit float.
    F64,
    /// Opaque bytes of a fixed width, carried and written back unchanged:
    /// extra bytes that no descriptor of type 1 to 10 covers (DM-3). They
    /// have no numeric value.
    Bytes(NonZeroU16),
}

impl StorageType {
    /// The number of bytes of one value.
    pub const fn size(self) -> usize {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
            Self::U64 | Self::I64 | Self::F64 => 8,
            Self::Bytes(width) => width.get() as usize,
        }
    }

    /// Whether the values are numbers: every type but opaque bytes.
    pub const fn is_numeric(self) -> bool {
        !matches!(self, Self::Bytes(_))
    }
}

impl fmt::Display for StorageType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::U8 => f.write_str("u8"),
            Self::I8 => f.write_str("i8"),
            Self::U16 => f.write_str("u16"),
            Self::I16 => f.write_str("i16"),
            Self::U32 => f.write_str("u32"),
            Self::I32 => f.write_str("i32"),
            Self::U64 => f.write_str("u64"),
            Self::I64 => f.write_str("i64"),
            Self::F32 => f.write_str("f32"),
            Self::F64 => f.write_str("f64"),
            Self::Bytes(width) => write!(f, "{width} opaque bytes"),
        }
    }
}

/// The scale and offset of a stored number, whose value is
/// `offset + scale × stored` (4.1), as in lasR.
///
/// The value is computed as two rounded `f64` operations, the product then
/// the sum, never as one fused multiply-add: cell indexes, conditions and
/// ownership are defined on that value (DM-16), and it must be the same on
/// every platform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scaling {
    scale: f64,
    offset: f64,
}

impl Scaling {
    /// Scale 1 and offset 0: the value is the stored number.
    pub const IDENTITY: Self = Self {
        scale: 1.0,
        offset: 0.0,
    };

    /// A scale and an offset. The scale must be finite and not zero, the
    /// offset finite.
    pub fn new(scale: f64, offset: f64) -> Result<Self, Error> {
        if scale.is_finite() && scale != 0.0 && offset.is_finite() {
            Ok(Self { scale, offset })
        } else {
            Err(Error::InvalidScaling { scale, offset })
        }
    }

    /// The scale.
    pub const fn scale(self) -> f64 {
        self.scale
    }

    /// The offset.
    pub const fn offset(self) -> f64 {
        self.offset
    }

    /// The value of a stored number already converted to `f64`:
    /// `fl(offset + fl(scale × stored))`. lasR converts the stored number
    /// with a C++ `static_cast<double>`, which rounds to nearest as Rust's
    /// `as f64` does.
    #[inline]
    pub fn value(self, stored: f64) -> f64 {
        self.offset + self.scale * stored
    }

    /// The coordinate of a stored integer (DM-13).
    #[inline]
    pub fn coordinate(self, stored: i32) -> f64 {
        self.value(f64::from(stored))
    }

    /// The stored integer nearest to a value: `(value − offset) / scale`
    /// rounded to the nearest integer, halves away from zero, as IO-25
    /// rounds a value written into a field. `None` when the result is not a
    /// number or does not fit in `i32`.
    pub fn stored(self, value: f64) -> Option<i32> {
        let q = ((value - self.offset) / self.scale).round();
        if q >= f64::from(i32::MIN) && q <= f64::from(i32::MAX) {
            // Exact: q is a whole number within the range of i32.
            Some(q as i32)
        } else {
            None
        }
    }
}

/// An attribute: a name, a storage type, a scale and offset, and a
/// description (4.1). Its value is `offset + scale × stored`; the scaling of
/// opaque bytes is not used.
///
/// An attribute of opaque bytes read from the extra bytes of LAS records
/// keeps the extra-bytes descriptor that described them, if one did, so
/// that a writer writes it back unchanged (DM-3, IO-23, D26).
#[derive(Clone, Debug, PartialEq)]
pub struct Attribute {
    name: Cow<'static, str>,
    storage: StorageType,
    scaling: Scaling,
    description: Cow<'static, str>,
    descriptor: Option<Box<[u8; EXTRA_BYTES_DESCRIPTOR]>>,
    /// The name in its file, when it is carried under another.
    name_in_file: Option<Cow<'static, str>>,
}

/// The bytes of a LAS extra-bytes descriptor (record 4 of `LASF_Spec`).
pub const EXTRA_BYTES_DESCRIPTOR: usize = 192;

/// The number of bytes of a point record that an extra-bytes descriptor
/// describes, as LASzip computes it (`LASattribute::get_size` in
/// `lasattributer.hpp` of the LASzip vendored in lasR at `c16f7aa9`,
/// Apache-2.0): for type 0 its options byte; for a type `t` above 0 the size
/// of the element type `(t − 1) mod 10` times `(t − 1) / 10 + 1` elements,
/// which gives the deprecated arrays of types 11 to 30 their 2 or 3
/// elements, and the reserved types above 30 LASzip's reading of them.
pub fn extra_bytes_size(descriptor: &[u8; EXTRA_BYTES_DESCRIPTOR]) -> usize {
    let (data_type, options) = (descriptor[2], descriptor[3]);
    if data_type == 0 {
        return usize::from(options);
    }
    const SIZES: [usize; 10] = [1, 1, 2, 2, 4, 4, 8, 8, 4, 8];
    let t = usize::from(data_type) - 1;
    SIZES[t % 10] * (t / 10 + 1)
}

impl Attribute {
    /// An attribute.
    pub fn new(
        name: impl Into<Cow<'static, str>>,
        storage: StorageType,
        scaling: Scaling,
        description: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            name: name.into(),
            storage,
            scaling,
            description: description.into(),
            descriptor: None,
            name_in_file: None,
        }
    }

    /// An attribute of `width` opaque bytes read from the extra bytes of
    /// LAS records (DM-3), with the extra-bytes descriptor that described
    /// them, or none for bytes that no descriptor covers. Its scaling is the
    /// identity, and unused.
    ///
    /// # Errors
    ///
    /// [`Error::DescriptorWidth`] when the descriptor describes another
    /// number of bytes than `width` ([`extra_bytes_size`]).
    pub fn extra_bytes(
        name: impl Into<Cow<'static, str>>,
        width: NonZeroU16,
        descriptor: Option<[u8; EXTRA_BYTES_DESCRIPTOR]>,
        description: impl Into<Cow<'static, str>>,
    ) -> Result<Self, Error> {
        if let Some(d) = &descriptor {
            let size = extra_bytes_size(d);
            if size != usize::from(width.get()) {
                return Err(Error::DescriptorWidth {
                    width: width.get(),
                    size,
                });
            }
        }
        Ok(Self {
            name: name.into(),
            storage: StorageType::Bytes(width),
            scaling: Scaling::IDENTITY,
            description: description.into(),
            descriptor: descriptor.map(Box::new),
            name_in_file: None,
        })
    }

    /// The attribute carried under another name, `name`: an extra-bytes
    /// attribute whose own cannot be used, being that of a canonical attribute
    /// or of one read before it, an alias, or none (DM-3, D34, D120). It keeps
    /// the name it has in its file ([`name_in_file`](Self::name_in_file)).
    pub fn carried_as(self, name: impl Into<Cow<'static, str>>) -> Self {
        let own = self.name_in_file.unwrap_or(self.name);
        Self {
            name: name.into(),
            name_in_file: Some(own),
            ..self
        }
    }

    /// A canonical attribute, with an offset of 0.
    const fn canonical(
        name: &'static str,
        storage: StorageType,
        scale: f64,
        description: &'static str,
    ) -> Self {
        Self {
            name: Cow::Borrowed(name),
            storage,
            scaling: Scaling { scale, offset: 0.0 },
            description: Cow::Borrowed(description),
            descriptor: None,
            name_in_file: None,
        }
    }

    /// Another scale and offset, for the coordinates.
    pub(crate) fn set_scaling(&mut self, scaling: Scaling) {
        self.scaling = scaling;
    }

    /// The name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The name of the attribute in its file: its name, or its own when it is
    /// [carried under another](Self::carried_as), empty for a descriptor
    /// without name. A writer gives a typed attribute this name, and the
    /// attributes of several files are matched by it (D125). An attribute of
    /// opaque bytes with a descriptor is written with that descriptor, which
    /// holds the same name. Bytes that no descriptor covers have none: this
    /// is then the generated one, and there is no
    /// [`descriptor`](Self::descriptor).
    pub fn name_in_file(&self) -> &str {
        self.name_in_file.as_ref().unwrap_or(&self.name)
    }

    /// The storage type.
    pub const fn storage(&self) -> StorageType {
        self.storage
    }

    /// The scale and offset.
    pub const fn scaling(&self) -> Scaling {
        self.scaling
    }

    /// The description.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The extra-bytes descriptor of an attribute of opaque bytes read from
    /// LAS records, as the file held it.
    pub fn descriptor(&self) -> Option<&[u8; EXTRA_BYTES_DESCRIPTOR]> {
        self.descriptor.as_deref()
    }
}

/// The canonical attributes of lasR (DM-2), with their storage. Which of them
/// a LAS point format has is decided by the readers; `X`, `Y` and `Z` take
/// the scale and offset of their source and are made by
/// [`Schema::new`](crate::Schema::new). The six flags are in
/// [`Flag`](crate::flags::Flag).
pub mod canonical {
    use super::{Attribute, StorageType};

    /// Name of the X coordinate, stored as a scaled `i32` (DM-13).
    pub const X: &str = "X";
    /// Name of the Y coordinate, stored as a scaled `i32` (DM-13).
    pub const Y: &str = "Y";
    /// Name of the Z coordinate, stored as a scaled `i32` (DM-13).
    pub const Z: &str = "Z";

    /// `Intensity`, `u16`.
    pub const INTENSITY: Attribute =
        Attribute::canonical("Intensity", StorageType::U16, 1.0, "Pulse return magnitude");
    /// `ReturnNumber`, `u8`: 0 to 15 for formats 6 to 10 (V29).
    pub const RETURN_NUMBER: Attribute = Attribute::canonical(
        "ReturnNumber",
        StorageType::U8,
        1.0,
        "Pulse return number for a given output pulse",
    );
    /// `NumberOfReturns`, `u8`: 0 to 15 for formats 6 to 10 (V29).
    pub const NUMBER_OF_RETURNS: Attribute = Attribute::canonical(
        "NumberOfReturns",
        StorageType::U8,
        1.0,
        "Total number of returns for a given pulse",
    );
    /// `Classification`, `u8`, without the flag bits of formats 0 to 5.
    pub const CLASSIFICATION: Attribute =
        Attribute::canonical("Classification", StorageType::U8, 1.0, "Class of the point");
    /// `UserData`, `u8`.
    pub const USER_DATA: Attribute = Attribute::canonical(
        "UserData",
        StorageType::U8,
        1.0,
        "Used at the user's discretion",
    );
    /// `ScanAngle` of formats 0 to 5: `i8` whole degrees.
    pub const SCAN_ANGLE_RANK: Attribute = Attribute::canonical(
        "ScanAngle",
        StorageType::I8,
        1.0,
        "Scan angle in degrees, rounded to a whole degree",
    );
    /// `ScanAngle` of formats 6 to 10: `i16` steps of 0.006 degree, which
    /// read as degrees.
    pub const SCAN_ANGLE: Attribute = Attribute::canonical(
        "ScanAngle",
        StorageType::I16,
        0.006,
        "Scan angle in degrees, stored in steps of 0.006 degree",
    );
    /// `PointSourceID`, `u16` (lasR holds it as `i16`, V15).
    pub const POINT_SOURCE_ID: Attribute = Attribute::canonical(
        "PointSourceID",
        StorageType::U16,
        1.0,
        "Source from which the point originated",
    );
    /// `gpstime`, `f64`.
    pub const GPS_TIME: Attribute = Attribute::canonical(
        "gpstime",
        StorageType::F64,
        1.0,
        "Time at which the point was observed",
    );
    /// `ScannerChannel`, `u8`, formats 6 to 10.
    pub const SCANNER_CHANNEL: Attribute = Attribute::canonical(
        "ScannerChannel",
        StorageType::U8,
        1.0,
        "Channel (scanner head) of a multi-channel system",
    );
    /// `R`, `u16`.
    pub const R: Attribute = Attribute::canonical("R", StorageType::U16, 1.0, "Red image channel");
    /// `G`, `u16`.
    pub const G: Attribute =
        Attribute::canonical("G", StorageType::U16, 1.0, "Green image channel");
    /// `B`, `u16`.
    pub const B: Attribute = Attribute::canonical("B", StorageType::U16, 1.0, "Blue image channel");
    /// `NIR`, `u16`.
    pub const NIR: Attribute =
        Attribute::canonical("NIR", StorageType::U16, 1.0, "Near infrared channel");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_of_the_storage_types() {
        let width = NonZeroU16::new(5).unwrap();
        let sizes = [
            (StorageType::U8, 1),
            (StorageType::I8, 1),
            (StorageType::U16, 2),
            (StorageType::I16, 2),
            (StorageType::U32, 4),
            (StorageType::I32, 4),
            (StorageType::U64, 8),
            (StorageType::I64, 8),
            (StorageType::F32, 4),
            (StorageType::F64, 8),
            (StorageType::Bytes(width), 5),
        ];
        for (storage, size) in sizes {
            assert_eq!(storage.size(), size, "{storage}");
            assert_eq!(
                storage.is_numeric(),
                !matches!(storage, StorageType::Bytes(_))
            );
        }
    }

    #[test]
    fn scaling_refuses_a_zero_or_infinite_scale_and_an_infinite_offset() {
        for (scale, offset) in [
            (0.0, 0.0),
            (-0.0, 0.0),
            (f64::NAN, 0.0),
            (f64::INFINITY, 0.0),
            (0.01, f64::NAN),
            (0.01, f64::NEG_INFINITY),
        ] {
            assert_eq!(
                Scaling::new(scale, offset).map_err(|e| e.to_string()),
                Err(Error::InvalidScaling { scale, offset }.to_string())
            );
        }
        let s = Scaling::new(-0.01, 5.0).unwrap();
        assert_eq!((s.scale(), s.offset()), (-0.01, 5.0));
    }

    #[test]
    fn a_value_is_the_product_then_the_sum_never_fused() {
        // fl(o + fl(s × X)) and the fused fl(o + s × X) differ here: the
        // product 0.1 × 3 is not exact, and the fused form keeps its low
        // bits.
        let s = Scaling::new(0.1, -0.3).unwrap();
        let two_steps = -0.3 + 0.1 * 3.0;
        assert_ne!(two_steps, 0.1f64.mul_add(3.0, -0.3));
        assert_eq!(s.coordinate(3).to_bits(), two_steps.to_bits());
        assert_eq!(s.value(3.0).to_bits(), two_steps.to_bits());
        // The identity keeps every integer of i32 and turns -0.0 into 0.0,
        // as lasR's `offset + scale * value` does.
        assert_eq!(Scaling::IDENTITY.coordinate(i32::MIN), f64::from(i32::MIN));
        assert!(Scaling::IDENTITY.value(-0.0).is_sign_positive());
    }

    #[test]
    fn stored_rounds_halves_away_from_zero_and_refuses_what_does_not_fit() {
        let s = Scaling::new(0.5, 10.0).unwrap();
        assert_eq!(s.stored(10.25), Some(1)); // 0.5 → 1
        assert_eq!(s.stored(9.75), Some(-1)); // -0.5 → -1
        assert_eq!(s.stored(10.0), Some(0));
        let unit = Scaling::IDENTITY;
        assert_eq!(unit.stored(f64::from(i32::MAX)), Some(i32::MAX));
        assert_eq!(unit.stored(f64::from(i32::MIN)), Some(i32::MIN));
        assert_eq!(unit.stored(f64::from(i32::MAX) + 0.49), Some(i32::MAX));
        assert_eq!(unit.stored(f64::from(i32::MAX) + 0.5), None);
        assert_eq!(unit.stored(f64::from(i32::MIN) - 0.5), None);
        assert_eq!(unit.stored(f64::NAN), None);
        assert_eq!(unit.stored(f64::INFINITY), None);
    }

    #[test]
    #[cfg_attr(miri, ignore = "slow under Miri")]
    fn stored_integers_round_trip_through_their_coordinate() {
        // Scales and offsets of real files, and stored integers from the
        // extremes of i32 inwards: the coordinate converted back gives the
        // same integer (DM-13, DM-15).
        let stored = [
            i32::MIN,
            i32::MIN + 1,
            -1_000_000_007,
            -123_456_789,
            -1,
            0,
            1,
            7,
            123_456_789,
            987_654_321,
            i32::MAX - 1,
            i32::MAX,
        ];
        for scale in [1.0, 0.1, 0.01, 0.001, 0.0001, 0.025, 0.3048] {
            for offset in [0.0, -0.005, 500_000.0, 4_400_000.0, 4_378_000.01, -9e6, 1e7] {
                let s = Scaling::new(scale, offset).unwrap();
                for &x in &stored {
                    assert_eq!(s.stored(s.coordinate(x)), Some(x), "{scale} {offset} {x}");
                }
                // A dense run in the middle of the range.
                let start = (4_378_000.0 - offset) / scale;
                if start.abs() < 2e9 {
                    let start = start as i32;
                    for x in start..start.saturating_add(2_000) {
                        assert_eq!(s.stored(s.coordinate(x)), Some(x), "{scale} {offset} {x}");
                    }
                }
            }
        }
    }

    #[test]
    fn opaque_extra_bytes_keep_their_descriptor() {
        let mut descriptor = [0u8; EXTRA_BYTES_DESCRIPTOR];
        descriptor[2] = 0;
        descriptor[3] = 3;
        let width = NonZeroU16::new(3).unwrap();
        let raw = Attribute::extra_bytes("raw", width, Some(descriptor), "undocumented").unwrap();
        assert_eq!(raw.storage(), StorageType::Bytes(width));
        assert_eq!(raw.scaling(), Scaling::IDENTITY);
        assert_eq!(raw.descriptor(), Some(&descriptor));
        assert_eq!(raw.description(), "undocumented");
        let trailing = Attribute::extra_bytes("extrabytes_9", width, None, "").unwrap();
        assert_eq!(trailing.descriptor(), None);
        // The descriptor is part of the attribute.
        assert_ne!(
            raw,
            Attribute::extra_bytes("raw", width, None, "undocumented").unwrap()
        );
        assert_eq!(canonical::INTENSITY.descriptor(), None);
        // A descriptor that describes another width cannot be carried.
        let four = NonZeroU16::new(4).unwrap();
        assert_eq!(
            Attribute::extra_bytes("raw", four, Some(descriptor), ""),
            Err(Error::DescriptorWidth { width: 4, size: 3 })
        );
    }

    #[test]
    fn an_attribute_carried_under_another_name_keeps_the_one_of_its_file() {
        let scaling = Scaling::new(0.5, 1.0).unwrap();
        let z = Attribute::new("z", StorageType::U16, scaling, "height");
        assert_eq!((z.name(), z.name_in_file()), ("z", "z"));
        let carried = z.clone().carried_as("extrabytes_4");
        assert_eq!(carried.name(), "extrabytes_4");
        assert_eq!(carried.name_in_file(), "z");
        assert_eq!(carried.storage(), StorageType::U16);
        assert_eq!(carried.scaling(), scaling);
        assert_eq!(carried.description(), "height");
        assert_ne!(carried, z);
        // Twice: still the name of the file.
        assert_eq!(carried.carried_as("other").name_in_file(), "z");
    }

    #[test]
    fn sizes_of_extra_bytes_descriptors() {
        let size = |data_type: u8, options: u8| {
            let mut d = [0u8; EXTRA_BYTES_DESCRIPTOR];
            d[2] = data_type;
            d[3] = options;
            extra_bytes_size(&d)
        };
        assert_eq!(size(0, 7), 7);
        assert_eq!(size(0, 0), 0);
        let typed: Vec<usize> = (1..=10).map(|t| size(t, 0)).collect();
        assert_eq!(typed, [1, 1, 2, 2, 4, 4, 8, 8, 4, 8]);
        assert_eq!(size(13, 0), 4);
        assert_eq!(size(24, 0), 6);
        assert_eq!(size(30, 0), 24);
        assert_eq!(size(31, 0), 4);
        assert_eq!(size(255, 0), 104);
    }

    #[test]
    fn canonical_attributes_have_lasr_names_and_dm2_storage() {
        use canonical::*;
        let table = [
            (&INTENSITY, "Intensity", StorageType::U16, 1.0),
            (&RETURN_NUMBER, "ReturnNumber", StorageType::U8, 1.0),
            (&NUMBER_OF_RETURNS, "NumberOfReturns", StorageType::U8, 1.0),
            (&CLASSIFICATION, "Classification", StorageType::U8, 1.0),
            (&USER_DATA, "UserData", StorageType::U8, 1.0),
            (&SCAN_ANGLE_RANK, "ScanAngle", StorageType::I8, 1.0),
            (&SCAN_ANGLE, "ScanAngle", StorageType::I16, 0.006),
            (&POINT_SOURCE_ID, "PointSourceID", StorageType::U16, 1.0),
            (&GPS_TIME, "gpstime", StorageType::F64, 1.0),
            (&SCANNER_CHANNEL, "ScannerChannel", StorageType::U8, 1.0),
            (&R, "R", StorageType::U16, 1.0),
            (&G, "G", StorageType::U16, 1.0),
            (&B, "B", StorageType::U16, 1.0),
            (&NIR, "NIR", StorageType::U16, 1.0),
        ];
        for (attribute, name, storage, scale) in table {
            assert_eq!(attribute.name(), name);
            assert_eq!(attribute.storage(), storage, "{name}");
            assert_eq!(attribute.scaling(), Scaling::new(scale, 0.0).unwrap());
            assert!(!attribute.description().is_empty());
        }
        // Formats 6 to 10: 30,000 steps read as 180 degrees.
        assert_eq!(SCAN_ANGLE.scaling().value(30_000.0), 180.0);
        assert_eq!(SCAN_ANGLE.scaling().value(-30_000.0), -180.0);
    }
}
