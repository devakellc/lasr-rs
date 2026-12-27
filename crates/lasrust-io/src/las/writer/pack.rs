//! Packing columns into point records: the inverse of
//! [`unpack`](super::super::unpack), driven by the same table of fields
//! ([`canonical_fields`]). One pass over the records per column, each a loop
//! of one storage type.
//!
//! An attribute whose storage and scale are those of its field is written as
//! it is stored; any other is written by its value, `offset + scale ×
//! stored`, rounded to the nearest number the field holds, halves away from
//! zero, as LASlib rounds (`I8_QUANTIZE`, `I16_QUANTIZE`). A value that does
//! not fit its field is an error that names the attribute and the value
//! (IO-25): lasR clamps it, replaces it or lets it wrap (V39, V55).
//!
//! X, Y and Z are the stored integers, unchanged (DM-15), and extra bytes
//! are copied. The engine's marks of the flags column are never written.

use std::ops::Range;

use lasrust_core::attribute::{Scaling, StorageType};
use lasrust_core::cloud::PointCloud;
use lasrust_core::column::{Element, Values};
use lasrust_core::flags::Flag;
use lasrust_core::schema::{AttributeId, Schema};

use super::super::format::{Decode, PointFormat, canonical_fields};

/// The largest scan angle of formats 0 to 5, in degrees either side (LAS 1.4
/// R15, "Scan Angle Rank").
const MAX_ANGLE_RANK: f64 = 90.0;
/// The largest scan angle of formats 6 to 10, in steps of 0.006 degree either
/// side (LAS 1.4 R15, "Scan Angle").
const MAX_ANGLE_STEPS: f64 = 30_000.0;

/// A value that its field cannot hold.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Misfit {
    pub(super) attribute: String,
    pub(super) value: f64,
}

/// A field of a record and the column its values come from.
#[derive(Clone, Debug)]
struct Field {
    column: usize,
    name: String,
    /// Where the field is and what it is, as the reader reads it.
    field: Decode,
    /// The scale and offset of the column.
    from: Scaling,
    /// Those of the field.
    to: Scaling,
    /// The stored values the field may hold.
    min: f64,
    max: f64,
}

impl Field {
    /// The number the field stores for a stored value of the column.
    #[inline]
    fn stored(&self, value: f64) -> Option<f64> {
        let q = if self.from == self.to {
            value.round()
        } else {
            ((self.from.value(value) - self.to.offset()) / self.to.scale()).round()
        };
        // False for what is not a number.
        (q >= self.min && q <= self.max).then_some(q)
    }
}

/// Where everything a record holds comes from.
#[derive(Clone, Debug)]
pub(super) struct Packing {
    /// The bytes of a record.
    len: usize,
    extended: bool,
    fields: Vec<Field>,
    /// The flags taken from the flags column.
    flags: u8,
    /// The columns copied into the extra bytes, the offset of each in a
    /// record and its width.
    extra: Vec<(usize, usize, usize)>,
}

/// The bits of a flag in a record.
fn flag_field(flag: Flag, extended: bool) -> Decode {
    let (offset, shift) = if extended {
        // The byte of formats 6 to 10 is that of the flags column.
        (15, flag.bit() as u8)
    } else {
        match flag {
            Flag::ScanDirectionFlag => (14, 6),
            Flag::EdgeOfFlightline => (14, 7),
            Flag::Synthetic => (15, 5),
            Flag::Keypoint => (15, 6),
            // No field for `Overlap`, which the plan drops.
            Flag::Withheld | Flag::Overlap => (15, 7),
        }
    };
    Decode::Bits {
        offset,
        shift,
        mask: 1,
    }
}

impl Packing {
    /// The packing of the attributes of `schema` into records of `format`
    /// and `len` bytes, whose extra bytes are the columns `extra`, one after
    /// the other. An attribute of the format that the schema lacks is
    /// written 0. The error is the name of an attribute of LAS that the
    /// schema holds as opaque bytes.
    pub(super) fn new(
        schema: &Schema,
        format: PointFormat,
        len: usize,
        extra: &[usize],
    ) -> Result<Self, String> {
        let extended = format.is_extended();
        let mut fields = Vec::new();
        let mut flags = 0;
        let mut add = |name: &str, field: Decode, to: Scaling| -> Result<(), String> {
            let Some(id) = schema.find(name) else {
                return Ok(());
            };
            let column = match id {
                AttributeId::Column(column) => column,
                AttributeId::Flag(flag) => {
                    flags |= flag.mask();
                    return Ok(());
                }
            };
            let attribute = &schema.attributes()[column];
            if !attribute.storage().is_numeric() {
                return Err(name.to_owned());
            }
            let (min, max) = match field {
                Decode::Bits { mask, .. } => (0.0, f64::from(mask)),
                Decode::U8(_) => (0.0, f64::from(u8::MAX)),
                Decode::U16(_) => (0.0, f64::from(u16::MAX)),
                // The scan angles are the signed fields of LAS records.
                Decode::I8(_) => (-MAX_ANGLE_RANK, MAX_ANGLE_RANK),
                Decode::I16(_) => (-MAX_ANGLE_STEPS, MAX_ANGLE_STEPS),
                _ => (f64::NEG_INFINITY, f64::INFINITY),
            };
            fields.push(Field {
                column,
                name: name.to_owned(),
                field,
                from: attribute.scaling(),
                to,
                min,
                max,
            });
            Ok(())
        };
        for (attribute, field) in canonical_fields(format) {
            add(attribute.name(), field, attribute.scaling())?;
        }
        for flag in Flag::ALL {
            if extended || flag != Flag::Overlap {
                add(flag.name(), flag_field(flag, extended), Scaling::IDENTITY)?;
            }
        }
        let mut at = usize::from(format.size());
        let extra = extra
            .iter()
            .map(|&column| {
                let width = schema.attributes()[column].storage().size();
                at += width;
                (column, at - width, width)
            })
            .collect();
        Ok(Self {
            len,
            extended,
            fields,
            flags,
            extra,
        })
    }

    /// The records of the points `points` of `cloud`, which has the schema
    /// the packing was made for.
    pub(super) fn pack(&self, cloud: &PointCloud, points: Range<usize>) -> Result<Vec<u8>, Misfit> {
        let len = self.len;
        let mut records = vec![0u8; points.len() * len];
        for (offset, values) in [(0, cloud.x()), (4, cloud.y()), (8, cloud.z())] {
            for (r, v) in records.chunks_exact_mut(len).zip(&values[points.clone()]) {
                r[offset..offset + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        let flags = &cloud.flags()[points.clone()];
        let mask = self.flags;
        if self.extended {
            for (r, f) in records.chunks_exact_mut(len).zip(flags) {
                r[15] |= f & mask;
            }
        } else {
            for (r, f) in records.chunks_exact_mut(len).zip(flags) {
                let f = f & mask;
                r[14] |= f & 0xC0;
                r[15] |= (f & 0x07) << 5;
            }
        }
        for field in &self.fields {
            let p = points.clone();
            match cloud.columns()[field.column].values() {
                Values::U8(v) => put(&mut records, len, field, &v[p]),
                Values::I8(v) => put(&mut records, len, field, &v[p]),
                Values::U16(v) => put(&mut records, len, field, &v[p]),
                Values::I16(v) => put(&mut records, len, field, &v[p]),
                Values::U32(v) => put(&mut records, len, field, &v[p]),
                Values::I32(v) => put(&mut records, len, field, &v[p]),
                Values::U64(v) => put(&mut records, len, field, &v[p]),
                Values::I64(v) => put(&mut records, len, field, &v[p]),
                Values::F32(v) => put(&mut records, len, field, &v[p]),
                Values::F64(v) => put(&mut records, len, field, &v[p]),
                // Refused by `new`.
                Values::Bytes { .. } => Ok(()),
            }?;
        }
        for &(column, offset, width) in &self.extra {
            // Little-endian on every supported platform (QR-9).
            let bytes = &cloud.columns()[column].as_bytes()[points.start * width..];
            for (r, v) in records.chunks_exact_mut(len).zip(bytes.chunks_exact(width)) {
                r[offset..offset + width].copy_from_slice(v);
            }
        }
        Ok(records)
    }
}

/// Writes the values of a column into a field of each record.
fn put<T: Element>(
    records: &mut [u8],
    len: usize,
    field: &Field,
    values: &[T],
) -> Result<(), Misfit> {
    match field.field {
        // Exact: `whole` gives a whole number within the range of the field.
        Decode::U8(o) => whole(records, len, field, values, |r, q| r[o] = q as u8),
        Decode::I8(o) => whole(records, len, field, values, |r, q| r[o] = q as i8 as u8),
        Decode::U16(o) => whole(records, len, field, values, |r, q| {
            r[o..o + 2].copy_from_slice(&(q as u16).to_le_bytes());
        }),
        Decode::I16(o) => whole(records, len, field, values, |r, q| {
            r[o..o + 2].copy_from_slice(&(q as i16).to_le_bytes());
        }),
        Decode::Bits { offset, shift, .. } => whole(records, len, field, values, |r, q| {
            r[offset] |= (q as u8) << shift;
        }),
        // The GPS time, the one field that is not a whole number: every bit
        // of a value stored as `f64` is kept.
        Decode::F64(o) => {
            let same = T::STORAGE == StorageType::F64 && field.from == Scaling::IDENTITY;
            for (r, v) in records.chunks_exact_mut(len).zip(values) {
                let v = v.to_f64();
                let v = if same { v } else { field.from.value(v) };
                r[o..o + 8].copy_from_slice(&v.to_le_bytes());
            }
            Ok(())
        }
        // No canonical attribute is of another kind (`canonical_fields`).
        _ => Ok(()),
    }
}

/// Writes values rounded to whole numbers of the field with `write`, each
/// checked against its range.
#[inline]
fn whole<T: Element>(
    records: &mut [u8],
    len: usize,
    field: &Field,
    values: &[T],
    write: impl Fn(&mut [u8], f64),
) -> Result<(), Misfit> {
    for (r, v) in records.chunks_exact_mut(len).zip(values) {
        let v = v.to_f64();
        match field.stored(v) {
            Some(q) => write(r, q),
            None => {
                return Err(Misfit {
                    attribute: field.name.clone(),
                    value: field.from.value(v),
                });
            }
        }
    }
    Ok(())
}
