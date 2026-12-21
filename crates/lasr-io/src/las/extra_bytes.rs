//! Extra bytes: the bytes of a point record after the standard fields of its
//! format, and the descriptors (`LASF_Spec` record 4) that give them names
//! and types (DM-3).
//!
//! A descriptor of type 1 to 10 makes a typed attribute; its scale applies
//! when option bit 3 is set and its offset when bit 4 is, else 1 and 0.
//! Descriptors of type 0 and 11 and above, and the bytes that no descriptor
//! covers, become attributes of opaque bytes: carried, never interpreted,
//! and written back with their descriptors (D26). The size of a descriptor
//! is LASzip's (`LASattribute::get_size` in `lasattributer.hpp` of the
//! LASzip vendored in lasR at `c16f7aa9`, Apache-2.0): the `options` byte for
//! type 0; for the others the size of the element type `(t − 1) mod 10`
//! times `(t − 1) / 10 + 1` elements, which gives the deprecated arrays of
//! types 11 to 30 their 2 or 3 elements and the reserved types above 30
//! LASzip's reading of them.
//!
//! As in lasR (`LASio.cpp`, `populate_header`, lasR issue 117; GPL-3), a
//! typed attribute that the records do not hold whole is kept and reads as
//! 0, with a warning; as in LASlib, several extra-bytes records are read one
//! after the other, and the bytes of a record after its last whole
//! descriptor are ignored, here with a warning (IO-24).
//!
//! A descriptor of type 1 to 10 whose scale is 0 or not finite, or whose
//! offset is not finite, makes no usable value: it is carried as opaque
//! bytes with its descriptor, with a warning. lasR applies them, and a scale
//! of 0 reads every value as the offset.
//!
//! Names are unique in a schema. A descriptor whose name an attribute read
//! before it already has (a canonical attribute, a flag of the format, an
//! earlier descriptor), or that has no name, is carried as opaque bytes with
//! its descriptor under the name `extrabytes_<offset>`, its offset among the
//! extra bytes, with a warning; the bytes that no descriptor covers are
//! carried under such a name too. lasR adds such an attribute under its own
//! name and then writes its values into the attribute read before it.

use std::num::NonZeroU16;

use lasr_core::attribute::{Attribute, Scaling, StorageType};

use super::format::Decode;
use crate::warning::WarningKind;

/// The bytes of one descriptor.
pub(crate) const DESCRIPTOR_SIZE: usize = 192;

/// An extra-bytes attribute and where its values are.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExtraAttribute {
    /// The attribute: typed, or opaque bytes with their descriptor.
    pub(crate) attribute: Attribute,
    /// Where its values are in a record.
    pub(crate) decode: Decode,
}

/// The size in bytes of a descriptor of `data_type` with these `options`.
fn descriptor_size(data_type: u8, options: u8) -> usize {
    if data_type == 0 {
        return usize::from(options);
    }
    const SIZES: [usize; 10] = [1, 1, 2, 2, 4, 4, 8, 8, 4, 8];
    let t = usize::from(data_type) - 1;
    SIZES[t % 10] * (t / 10 + 1)
}

/// The storage of a typed descriptor, types 1 to 10.
fn storage(data_type: u8) -> StorageType {
    match data_type {
        1 => StorageType::U8,
        2 => StorageType::I8,
        3 => StorageType::U16,
        4 => StorageType::I16,
        5 => StorageType::U32,
        6 => StorageType::I32,
        7 => StorageType::U64,
        8 => StorageType::I64,
        9 => StorageType::F32,
        _ => StorageType::F64,
    }
}

fn typed_decode(storage: StorageType, offset: usize) -> Decode {
    match storage {
        StorageType::U8 => Decode::U8(offset),
        StorageType::I8 => Decode::I8(offset),
        StorageType::U16 => Decode::U16(offset),
        StorageType::I16 => Decode::I16(offset),
        StorageType::U32 => Decode::U32(offset),
        StorageType::I32 => Decode::I32(offset),
        StorageType::U64 => Decode::U64(offset),
        StorageType::I64 => Decode::I64(offset),
        StorageType::F32 => Decode::F32(offset),
        _ => Decode::F64(offset),
    }
}

/// A NUL-padded text field as a string, up to its first NUL; bytes that are
/// not UTF-8 are replaced.
pub(crate) fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// The extra-bytes attributes of records whose extra bytes start at byte
/// `start` of a record and are `held` bytes long, from `descriptors`, the
/// payloads of the extra-bytes records one after the other. `taken` says
/// whether a name is that of an attribute or a flag read before them.
pub(crate) fn layout(
    descriptors: &[u8],
    start: usize,
    held: usize,
    taken: &dyn Fn(&str) -> bool,
    warnings: &mut Vec<WarningKind>,
) -> Vec<ExtraAttribute> {
    if !descriptors.len().is_multiple_of(DESCRIPTOR_SIZE) {
        warnings.push(WarningKind::ExtraBytesLength {
            length: descriptors.len() as u64,
        });
    }
    let mut out: Vec<ExtraAttribute> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let is_taken = |name: &str, names: &[String]| {
        name.is_empty() || taken(name) || names.iter().any(|n| n == name)
    };
    // The descriptors follow one another from the first extra byte:
    // `described` is the end of the bytes they describe, whether the records
    // hold them or not, and `covered` the end of those held whole.
    let mut described = 0usize;
    let mut covered = 0usize;
    let mut unbacked = Vec::new();
    for d in descriptors.as_chunks::<DESCRIPTOR_SIZE>().0 {
        let (data_type, options) = (d[2], d[3]);
        let name = text(&d[4..36]);
        let size = descriptor_size(data_type, options);
        let at = described;
        described += size;
        if size == 0 {
            warnings.push(WarningKind::ExtraBytesEmpty { name });
            continue;
        }
        let typed = if (1..=10).contains(&data_type) {
            match typed_attribute(d, data_type, options, &name) {
                Ok(attribute) => Some(attribute),
                Err((scale, offset)) => {
                    warnings.push(WarningKind::ExtraBytesScaling {
                        name: name.clone(),
                        scale: scale.to_bits(),
                        offset: offset.to_bits(),
                    });
                    None
                }
            }
        } else {
            None
        };
        if described > held {
            // lasR keeps a typed attribute that the records do not hold
            // whole, which reads as 0; opaque bytes that are not there are
            // nothing to carry.
            if let Some(attribute) = typed.filter(|_| !is_taken(&name, &names)) {
                names.push(name.clone());
                out.push(ExtraAttribute {
                    attribute,
                    decode: Decode::Zero,
                });
            }
            unbacked.push(name);
            continue;
        }
        covered = described;
        let offset = start + at;
        if let Some(attribute) = typed.filter(|_| !is_taken(&name, &names)) {
            out.push(ExtraAttribute {
                decode: typed_decode(attribute.storage(), offset),
                attribute,
            });
            names.push(name);
            continue;
        }
        let carried = if is_taken(&name, &names) {
            let carried = fallback(at, &names, &is_taken);
            warnings.push(WarningKind::ExtraBytesRenamed {
                name: name.clone(),
                carried_as: carried.clone(),
            });
            carried
        } else {
            name
        };
        out.push(opaque(&carried, offset, size, Some(d), text(&d[160..192])));
        names.push(carried);
    }
    if !unbacked.is_empty() {
        warnings.push(WarningKind::ExtraBytesUnbacked {
            described: described as u64,
            held: held as u64,
            attributes: unbacked,
        });
    }
    if covered < held {
        let name = fallback(covered, &names, &is_taken);
        out.push(opaque(
            &name,
            start + covered,
            held - covered,
            None,
            String::from("Extra bytes that no descriptor covers"),
        ));
    }
    out
}

/// `extrabytes_<at>`, made unique with underscores.
fn fallback(at: usize, names: &[String], is_taken: &dyn Fn(&str, &[String]) -> bool) -> String {
    let mut name = format!("extrabytes_{at}");
    while is_taken(&name, names) {
        name.push('_');
    }
    name
}

/// The typed attribute of a descriptor of type 1 to 10, or the scale and
/// offset it gives when they make no scaling: a scale of 0 or not finite,
/// an offset not finite.
fn typed_attribute(
    d: &[u8],
    data_type: u8,
    options: u8,
    name: &str,
) -> Result<Attribute, (f64, f64)> {
    let f64_at = |at: usize| {
        let mut b = [0; 8];
        b.copy_from_slice(&d[at..at + 8]);
        f64::from_le_bytes(b)
    };
    let scale = if options & 0x08 != 0 {
        f64_at(112)
    } else {
        1.0
    };
    let offset = if options & 0x10 != 0 {
        f64_at(136)
    } else {
        0.0
    };
    let scaling = Scaling::new(scale, offset).map_err(|_| (scale, offset))?;
    Ok(Attribute::new(
        name.to_owned(),
        storage(data_type),
        scaling,
        text(&d[160..192]),
    ))
}

fn opaque(
    name: &str,
    offset: usize,
    width: usize,
    descriptor: Option<&[u8]>,
    description: String,
) -> ExtraAttribute {
    // At most the extra bytes of a record, less than 2^16, and not 0.
    let w = NonZeroU16::new(width as u16).unwrap_or(NonZeroU16::MIN);
    let descriptor = descriptor.map(|d| {
        let mut out = [0; DESCRIPTOR_SIZE];
        out.copy_from_slice(d);
        out
    });
    ExtraAttribute {
        attribute: Attribute::extra_bytes(name.to_owned(), w, descriptor, description),
        decode: Decode::Opaque { offset, width },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A descriptor: type, options, name, scale and offset in their first
    /// slots, description.
    fn descriptor(data_type: u8, options: u8, name: &str, scale: f64, offset: f64) -> Vec<u8> {
        let mut d = vec![0u8; DESCRIPTOR_SIZE];
        d[2] = data_type;
        d[3] = options;
        d[4..4 + name.len()].copy_from_slice(name.as_bytes());
        d[112..120].copy_from_slice(&scale.to_le_bytes());
        d[136..144].copy_from_slice(&offset.to_le_bytes());
        d[160..164].copy_from_slice(b"desc");
        d
    }

    fn names(layout: &[ExtraAttribute]) -> Vec<(&str, Decode)> {
        layout
            .iter()
            .map(|e| (e.attribute.name(), e.decode))
            .collect()
    }

    #[test]
    fn sizes_of_descriptors() {
        assert_eq!(descriptor_size(0, 7), 7);
        assert_eq!(descriptor_size(0, 0), 0);
        let sizes: Vec<usize> = (1..=10).map(|t| descriptor_size(t, 0)).collect();
        assert_eq!(sizes, [1, 1, 2, 2, 4, 4, 8, 8, 4, 8]);
        // Deprecated arrays: 2 elements for 11 to 20, 3 for 21 to 30.
        assert_eq!(descriptor_size(13, 0), 4);
        assert_eq!(descriptor_size(24, 0), 6);
        assert_eq!(descriptor_size(30, 0), 24);
        // Reserved types, as LASzip computes them.
        assert_eq!(descriptor_size(31, 0), 4);
        assert_eq!(descriptor_size(255, 0), 104);
    }

    #[test]
    fn typed_opaque_and_trailing_bytes() {
        let mut d = descriptor(3, 0x18, "a", 0.5, 10.0);
        d.extend(descriptor(0, 3, "raw", 0.0, 0.0));
        d.extend(descriptor(24, 0, "tri", 0.0, 0.0));
        // Bits 3 and 4 clear: the scale and offset fields are ignored.
        d.extend(descriptor(9, 0, "f", 7.0, 7.0));
        let mut warnings = Vec::new();
        let l = layout(&d, 20, 2 + 3 + 6 + 4 + 5, &|_| false, &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            names(&l),
            [
                ("a", Decode::U16(20)),
                (
                    "raw",
                    Decode::Opaque {
                        offset: 22,
                        width: 3
                    }
                ),
                (
                    "tri",
                    Decode::Opaque {
                        offset: 25,
                        width: 6
                    }
                ),
                ("f", Decode::F32(31)),
                (
                    "extrabytes_15",
                    Decode::Opaque {
                        offset: 35,
                        width: 5
                    }
                ),
            ]
        );
        let a = &l[0].attribute;
        assert_eq!(a.scaling(), Scaling::new(0.5, 10.0).unwrap());
        assert_eq!(a.description(), "desc");
        assert_eq!(a.descriptor(), None);
        assert_eq!(l[3].attribute.scaling(), Scaling::IDENTITY);
        assert_eq!(l[1].attribute.descriptor().unwrap()[..], d[192..384]);
        assert_eq!(l[4].attribute.descriptor(), None);
    }

    #[test]
    fn unbacked_attributes_read_as_zero() {
        let mut d = descriptor(3, 0, "backed", 0.0, 0.0);
        d.extend(descriptor(6, 0, "unbacked", 0.0, 0.0));
        d.extend(descriptor(0, 2, "raw", 0.0, 0.0));
        let mut warnings = Vec::new();
        let l = layout(&d, 28, 4, &|_| false, &mut warnings);
        // 'unbacked' needs bytes 2 to 6 of 4: 0; the two bytes it would have
        // covered are carried.
        assert_eq!(
            names(&l),
            [
                ("backed", Decode::U16(28)),
                ("unbacked", Decode::Zero),
                (
                    "extrabytes_2",
                    Decode::Opaque {
                        offset: 30,
                        width: 2
                    }
                ),
            ]
        );
        assert_eq!(
            warnings,
            [WarningKind::ExtraBytesUnbacked {
                described: 8,
                held: 4,
                attributes: vec!["unbacked".into(), "raw".into()],
            }]
        );
    }

    #[test]
    fn names_taken_empty_or_without_scaling_are_carried_unread() {
        let mut d = descriptor(1, 0, "Intensity", 0.0, 0.0);
        d.extend(descriptor(1, 0, "x", 0.0, 0.0));
        d.extend(descriptor(1, 0, "x", 0.0, 0.0));
        d.extend(descriptor(1, 0, "", 0.0, 0.0));
        d.extend(descriptor(1, 0x08, "zero_scale", 0.0, 0.0));
        d.extend(descriptor(0, 0, "nothing", 0.0, 0.0));
        d.extend([1, 2, 3]);
        let mut warnings = Vec::new();
        let l = layout(&d, 20, 5, &|n| n == "Intensity", &mut warnings);
        let opaque = |offset, width| Decode::Opaque { offset, width };
        assert_eq!(
            names(&l),
            [
                ("extrabytes_0", opaque(20, 1)),
                ("x", Decode::U8(21)),
                ("extrabytes_2", opaque(22, 1)),
                ("extrabytes_3", opaque(23, 1)),
                ("zero_scale", opaque(24, 1)),
            ]
        );
        let renamed = |name: &str, carried: &str| WarningKind::ExtraBytesRenamed {
            name: name.into(),
            carried_as: carried.into(),
        };
        assert_eq!(
            warnings,
            [
                WarningKind::ExtraBytesLength {
                    length: 6 * 192 + 3
                },
                renamed("Intensity", "extrabytes_0"),
                renamed("x", "extrabytes_2"),
                renamed("", "extrabytes_3"),
                WarningKind::ExtraBytesScaling {
                    name: "zero_scale".into(),
                    scale: 0f64.to_bits(),
                    offset: 0f64.to_bits()
                },
                WarningKind::ExtraBytesEmpty {
                    name: "nothing".into()
                },
            ]
        );
        // A fallback name that is taken grows.
        let l = layout(
            &descriptor(1, 0, "", 0.0, 0.0),
            20,
            1,
            &|n| n == "extrabytes_0",
            &mut warnings,
        );
        assert_eq!(l[0].attribute.name(), "extrabytes_0_");
    }
}
