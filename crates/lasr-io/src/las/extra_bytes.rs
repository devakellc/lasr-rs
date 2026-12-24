//! Extra bytes: the bytes of a point record after the standard fields of its
//! format, and the descriptors (`LASF_Spec` record 4) that give them names
//! and types (DM-3).
//!
//! A descriptor of type 1 to 10 makes a typed attribute; its scale applies
//! when option bit 3 is set and its offset when bit 4 is, else 1 and 0.
//! Descriptors of type 0 and 11 and above, and the bytes that no descriptor
//! covers, become attributes of opaque bytes: carried, never interpreted,
//! and written back with their descriptors (D26). The size of a descriptor
//! is LASzip's ([`extra_bytes_size`]).
//!
//! Each extra-bytes record is cut into its own whole descriptors, and the
//! records are read one after the other, as LASlib reads them
//! (`lasreader_las.cpp` of the LASlib vendored in lasR at `c16f7aa9`,
//! LGPL-2.1); the bytes of a record after its last whole descriptor are
//! ignored, with a warning (IO-24). As in lasR (`LASio.cpp`,
//! `populate_header`, lasR issue 117; GPL-3), a typed attribute that the
//! records do not hold whole is kept and reads as 0, with a warning; here at
//! most [`MAX_ZERO_ATTRIBUTES`] of them, so that the memory a read allocates
//! stays bounded by what the file holds, the others dropped and counted.
//!
//! A descriptor of type 1 to 10 whose scale is 0 or not finite, or whose
//! offset is not finite, makes no usable value: it is carried as opaque
//! bytes with its descriptor, with a warning (D35). lasR applies them, and a
//! scale of 0 reads every value as the offset.
//!
//! At most the first [`MAX_DESCRIPTORS`] descriptors are read (D166): the bytes
//! that the others describe are carried as those that no descriptor covers,
//! with a warning, and [`Described`] tells a writer which they are.
//!
//! Names are unique in a schema. The first descriptor of a name is read; a
//! descriptor whose name an earlier one has, that has the name of a canonical
//! attribute or a flag of DM-2 whether the point format has it or not, or
//! that has no name, is carried as opaque bytes with its descriptor under the
//! name `extrabytes_<offset>`, its offset among the extra bytes, with a
//! warning (D34); the bytes that no descriptor covers are carried under such
//! a name too. lasR adds such an attribute under its own name and then
//! writes its values into the attribute read before it.
//!
//! An attribute named as an alias of a canonical attribute (appendix A, such
//! as `z` or `intensity`) is carried under such a name as well, with a
//! warning, but keeps its type and its values (D120): an alias then always
//! means the canonical attribute, and conditions and metrics reach the values
//! under the name given. It keeps its own name for a writer, as those carried
//! as opaque bytes keep theirs in their descriptor. Two attributes of one
//! alias both keep their values (D127).
//!
//! A generated name is none that a descriptor of the file has, whether it
//! stands before or after and is read or not, so that it never takes the name
//! of an attribute that has one.

use std::collections::HashSet;
use std::num::NonZeroU16;

use lasr_core::alias::canonical_of_alias;
use lasr_core::attribute::{
    Attribute, EXTRA_BYTES_DESCRIPTOR, Scaling, StorageType, extra_bytes_size,
};

use lasr_core::record::Record;

use super::format::Decode;
use super::records::{EXTRA_BYTES, LASF_SPEC, MAX_EVLR_BYTES};
use crate::warning::{AliasRenamed, Collector, MAX_LISTED_ALIASES, WarningKind};

/// The bytes of one descriptor.
pub(crate) const DESCRIPTOR_SIZE: usize = EXTRA_BYTES_DESCRIPTOR;

/// The most extra-bytes attributes that read as 0 for want of bytes in the
/// records (IO-24, lasR issue 117): beyond, they are dropped. A limit for the
/// owner to confirm: 16 attributes of at most 8 bytes add at most 128 bytes
/// per point to a read, whatever the descriptors say.
pub const MAX_ZERO_ATTRIBUTES: usize = 16;

/// The most extra-bytes descriptors that are read of a file (IO-33, D166):
/// those that 1 MiB holds, as much as is read of extended records. Each makes
/// an attribute, of up to 600 bytes, that the catalog keeps for the run.
pub const MAX_DESCRIPTORS: usize = MAX_EVLR_BYTES as usize / DESCRIPTOR_SIZE;

/// The names of dropped attributes a warning lists.
pub(crate) const LISTED: usize = 8;

/// An extra-bytes attribute and where its values are.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExtraAttribute {
    /// The attribute: typed, or opaque bytes with their descriptor.
    pub(crate) attribute: Attribute,
    /// Where its values are in a record.
    pub(crate) decode: Decode,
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
    String::from_utf8_lossy(until_nul(bytes)).into_owned()
}

/// The bytes of a NUL-padded text field.
pub(crate) fn until_nul(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())]
}

/// The descriptors of a file, from its records, as [`layout`] reads them.
pub(crate) struct Described<'a> {
    /// The payloads they are in, in the order they are read.
    pub(crate) payloads: Vec<&'a [u8]>,
    /// Whether they are those of extended records of which one was left in
    /// the file, being too long: `payloads` are those before it.
    pub(crate) unread: bool,
}

impl<'a> Described<'a> {
    /// Those of the variable-length records among `records`, or when none of
    /// them holds a whole one, those of the extended records after them (D38).
    /// They follow one another from the first extra byte, so that after a
    /// record that was not read it is not known what the next describe.
    pub(crate) fn of(records: impl Iterator<Item = &'a Record> + Clone) -> Self {
        let own = |extended: bool| {
            records
                .clone()
                .filter(move |r| r.extended == extended && r.is(LASF_SPEC, EXTRA_BYTES))
                .map(|r| r.payload.bytes())
        };
        let mut payloads: Vec<&[u8]> = own(false).flatten().collect();
        let mut unread = false;
        if !payloads.iter().any(|p| p.len() >= DESCRIPTOR_SIZE) {
            payloads.extend(own(true).map_while(|p| p));
            unread = own(true).any(|p| p.is_none());
        }
        Self { payloads, unread }
    }

    /// The descriptors, whole ones only.
    pub(crate) fn all(&self) -> impl Iterator<Item = &'a [u8; DESCRIPTOR_SIZE]> {
        self.payloads
            .iter()
            .flat_map(|p| p.as_chunks::<DESCRIPTOR_SIZE>().0)
    }
}

/// Whether `attribute` is what [`layout`] made of the descriptor `d`.
pub(crate) fn is_made_of(attribute: &Attribute, d: &[u8; DESCRIPTOR_SIZE]) -> bool {
    if let Some(own) = attribute.descriptor() {
        return own == d;
    }
    let name = text(&d[4..36]);
    (1..=10).contains(&d[2])
        && typed_attribute(d, d[2], d[3], &name).is_ok_and(|made| {
            made.storage() == attribute.storage()
                && made.scaling() == attribute.scaling()
                && made.description() == attribute.description()
                && name == attribute.name_in_file()
        })
}

/// Whether `attribute` is the bytes from byte `at` of the extra bytes that no
/// descriptor read covers.
pub(crate) fn is_bare_from(attribute: &Attribute, at: usize) -> bool {
    let own = attribute.name().strip_prefix(GENERATED);
    attribute.descriptor().is_none()
        && own.is_some_and(|k| k.trim_end_matches('_') == at.to_string())
}

/// The extra-bytes attributes of records whose extra bytes start at byte
/// `start` of a record and are `held` bytes long, from `records`, the
/// payloads of the extra-bytes records in the order they are read, each cut
/// into its own whole descriptors. `taken` says whether a name is that of an
/// attribute or a flag read before them, or reserved. Linear in the number of
/// descriptors.
pub(crate) fn layout(
    records: &[&[u8]],
    start: usize,
    held: usize,
    taken: &dyn Fn(&str) -> bool,
    warnings: &mut Collector,
) -> Vec<ExtraAttribute> {
    layout_up_to(MAX_DESCRIPTORS, records, start, held, taken, warnings)
}

/// [`layout`] of the first `most` descriptors, which is another number only
/// in tests.
pub(crate) fn layout_up_to(
    most: usize,
    records: &[&[u8]],
    start: usize,
    held: usize,
    taken: &dyn Fn(&str) -> bool,
    warnings: &mut Collector,
) -> Vec<ExtraAttribute> {
    let mut out: Vec<ExtraAttribute> = Vec::new();
    let mut names: HashSet<String> = HashSet::new();
    let is_taken = |name: &str, names: &HashSet<String>| {
        name.is_empty() || taken(name) || names.contains(name)
    };
    // The names of the file itself, which no generated name takes, as their
    // bytes. A name in a descriptor has at most 32 bytes, which bounds the
    // underscores tried.
    let own: HashSet<&[u8]> = records
        .iter()
        .flat_map(|record| record.as_chunks::<DESCRIPTOR_SIZE>().0)
        .map(|d| until_nul(&d[4..36]))
        .filter(|name| name.starts_with(GENERATED.as_bytes()))
        .collect();
    let is_used = |name: &str, names: &HashSet<String>| {
        own.contains(name.as_bytes()) || is_taken(name, names)
    };
    let mut aliases = Aliases::default();
    // The descriptors follow one another from the first extra byte:
    // `described` is the end of the bytes they describe, whether the records
    // hold them or not, and `covered` the end of those held whole.
    let mut described = 0usize;
    let mut covered = 0usize;
    let mut zero = Vec::new();
    let mut dropped = Vec::new();
    let mut dropped_count = 0u64;
    let mut count = 0usize;
    for (index, record) in records.iter().enumerate() {
        if !record.len().is_multiple_of(DESCRIPTOR_SIZE) {
            warnings.push(WarningKind::ExtraBytesLength {
                record: u32::try_from(index).unwrap_or(u32::MAX),
                length: record.len() as u64,
            });
        }
        for d in record.as_chunks::<DESCRIPTOR_SIZE>().0 {
            count += 1;
            if count > most {
                continue;
            }
            let (data_type, options) = (d[2], d[3]);
            let size = extra_bytes_size(d);
            let at = described;
            described += size;
            if size == 0 {
                warnings.push(WarningKind::ExtraBytesEmpty {
                    name: text(&d[4..36]),
                });
                continue;
            }
            let name = text(&d[4..36]);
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
                // whole, which reads as 0; here at most a few. Opaque bytes
                // that are not there are nothing to carry.
                match typed.filter(|_| !is_taken(&name, &names)) {
                    Some(attribute) if zero.len() < MAX_ZERO_ATTRIBUTES => {
                        let (attribute, name) = unaliased(attribute, name, &mut aliases, &|| {
                            fallback(at, &names, &is_used)
                        });
                        names.insert(name.clone());
                        zero.push(name);
                        out.push(ExtraAttribute {
                            attribute,
                            decode: Decode::Zero,
                        });
                    }
                    _ => {
                        if dropped.len() < LISTED {
                            dropped.push(name);
                        }
                        dropped_count += 1;
                    }
                }
                continue;
            }
            covered = described;
            let offset = start + at;
            if let Some(attribute) = typed.filter(|_| !is_taken(&name, &names)) {
                let (attribute, name) = unaliased(attribute, name, &mut aliases, &|| {
                    fallback(at, &names, &is_used)
                });
                out.push(ExtraAttribute {
                    decode: typed_decode(attribute.storage(), offset),
                    attribute,
                });
                names.insert(name);
                continue;
            }
            let carried = if let Some(canonical) = canonical_of_alias(&name) {
                let carried_as = fallback(at, &names, &is_used);
                aliases.push(AliasRenamed {
                    name: name.clone(),
                    carried_as: carried_as.clone(),
                    canonical,
                    opaque: true,
                });
                carried_as
            } else if is_taken(&name, &names) {
                let carried = fallback(at, &names, &is_used);
                warnings.push(WarningKind::ExtraBytesRenamed {
                    name: name.clone(),
                    carried_as: carried.clone(),
                });
                carried
            } else {
                name.clone()
            };
            if let Some(mut e) = opaque(&name, offset, size, Some(d), text(&d[160..192])) {
                if carried != name {
                    e.attribute = e.attribute.carried_as(carried.clone());
                }
                names.insert(carried);
                out.push(e);
            }
        }
    }
    if aliases.count > 0 {
        warnings.push(WarningKind::ExtraBytesAliases {
            renamed: aliases.listed,
            count: aliases.count,
        });
    }
    if !zero.is_empty() || dropped_count > 0 {
        warnings.push(WarningKind::ExtraBytesUnbacked {
            described: described as u64,
            held: held as u64,
            zero,
            dropped,
            dropped_count,
        });
    }
    let unread = count > most;
    let mut carried_as = None;
    if covered < held {
        let name = fallback(covered, &names, &is_used);
        carried_as = Some(name.clone());
        out.extend(opaque(
            &name,
            start + covered,
            held - covered,
            None,
            String::from(if unread {
                "Extra bytes whose descriptors were not read"
            } else {
                "Extra bytes that no descriptor covers"
            }),
        ));
    }
    if unread {
        warnings.push(WarningKind::ExtraBytesNotRead {
            count: count as u64,
            carried_as,
        });
    }
    out
}

/// The attributes named as aliases: the first ones, and the number of all.
#[derive(Default)]
struct Aliases {
    listed: Vec<AliasRenamed>,
    count: u64,
}

impl Aliases {
    fn push(&mut self, renamed: AliasRenamed) {
        self.count += 1;
        if self.listed.len() < MAX_LISTED_ALIASES {
            self.listed.push(renamed);
        }
    }
}

/// A typed attribute and the name it is read under: its own, or `free()`,
/// noted in `aliases`, when its own is an alias (D120). An alias is no reserved
/// name and no attribute is ever read under one, so it is never taken: two
/// attributes of one alias both keep their values.
fn unaliased(
    attribute: Attribute,
    name: String,
    aliases: &mut Aliases,
    free: &dyn Fn() -> String,
) -> (Attribute, String) {
    let Some(canonical) = canonical_of_alias(&name) else {
        return (attribute, name);
    };
    let carried_as = free();
    aliases.push(AliasRenamed {
        name,
        carried_as: carried_as.clone(),
        canonical,
        opaque: false,
    });
    (attribute.carried_as(carried_as.clone()), carried_as)
}

/// How a generated name starts.
pub(crate) const GENERATED: &str = "extrabytes_";

/// `extrabytes_<at>`, made unique with underscores.
fn fallback(
    at: usize,
    names: &HashSet<String>,
    is_used: &dyn Fn(&str, &HashSet<String>) -> bool,
) -> String {
    let mut name = format!("{GENERATED}{at}");
    while is_used(&name, names) {
        name.push('_');
    }
    name
}

/// The typed attribute of a descriptor of type 1 to 10, or the scale and
/// offset it gives when they make no scaling: a scale of 0 or not finite,
/// an offset not finite.
pub(crate) fn typed_attribute(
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

/// An attribute of `width` opaque bytes at `offset`, with its descriptor.
/// `None` only for a width of 0 or of 2^16 and more, which a record of at
/// most 65,535 bytes cannot hold, or one that its descriptor contradicts,
/// which the callers' sizes exclude.
fn opaque(
    name: &str,
    offset: usize,
    width: usize,
    descriptor: Option<&[u8; DESCRIPTOR_SIZE]>,
    description: String,
) -> Option<ExtraAttribute> {
    let w = NonZeroU16::new(u16::try_from(width).ok()?)?;
    let attribute =
        Attribute::extra_bytes(name.to_owned(), w, descriptor.copied(), description).ok()?;
    Some(ExtraAttribute {
        attribute,
        decode: Decode::Opaque { offset, width },
    })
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

    fn kinds(warnings: Collector) -> Vec<WarningKind> {
        let location = crate::Location::Local("x".into());
        warnings
            .finish(&location)
            .into_iter()
            .map(|w| w.kind)
            .collect()
    }

    #[test]
    fn typed_opaque_and_trailing_bytes() {
        let mut d = descriptor(3, 0x18, "amp", 0.5, 10.0);
        d.extend(descriptor(0, 3, "raw", 0.0, 0.0));
        d.extend(descriptor(24, 0, "tri", 0.0, 0.0));
        // Bits 3 and 4 clear: the scale and offset fields are ignored.
        d.extend(descriptor(9, 0, "f", 7.0, 7.0));
        let mut warnings = Collector::default();
        let l = layout(&[&d], 20, 2 + 3 + 6 + 4 + 5, &|_| false, &mut warnings);
        assert!(kinds(warnings).is_empty());
        let opaque = |offset, width| Decode::Opaque { offset, width };
        assert_eq!(
            names(&l),
            [
                ("amp", Decode::U16(20)),
                ("raw", opaque(22, 3)),
                ("tri", opaque(25, 6)),
                ("f", Decode::F32(31)),
                ("extrabytes_15", opaque(35, 5)),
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
    fn unbacked_attributes_read_as_zero_or_are_dropped() {
        let mut d = descriptor(3, 0, "backed", 0.0, 0.0);
        d.extend(descriptor(6, 0, "unbacked", 0.0, 0.0));
        d.extend(descriptor(0, 2, "raw", 0.0, 0.0));
        let mut warnings = Collector::default();
        let l = layout(&[&d], 28, 4, &|_| false, &mut warnings);
        // 'unbacked' needs bytes 2 to 6 of 4: 0; the two bytes it would have
        // covered are carried; 'raw', opaque, is dropped.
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
            kinds(warnings),
            [WarningKind::ExtraBytesUnbacked {
                described: 8,
                held: 4,
                zero: vec!["unbacked".into()],
                dropped: vec!["raw".into()],
                dropped_count: 1,
            }]
        );
    }

    /// At most `MAX_ZERO_ATTRIBUTES` read as 0; the others are counted.
    #[test]
    fn attributes_read_as_zero_are_limited() {
        let mut d = Vec::new();
        for i in 0..1_000 {
            d.extend(descriptor(10, 0, &format!("v{i}"), 0.0, 0.0));
        }
        let mut warnings = Collector::default();
        let l = layout(&[&d], 20, 0, &|_| false, &mut warnings);
        assert_eq!(l.len(), MAX_ZERO_ATTRIBUTES);
        assert!(l.iter().all(|e| e.decode == Decode::Zero));
        let kinds = kinds(warnings);
        let [
            WarningKind::ExtraBytesUnbacked {
                zero,
                dropped,
                dropped_count,
                ..
            },
        ] = &kinds[..]
        else {
            panic!("{kinds:?}")
        };
        assert_eq!(zero.len(), MAX_ZERO_ATTRIBUTES);
        assert_eq!(dropped.len(), LISTED);
        assert_eq!(*dropped_count, 1_000 - MAX_ZERO_ATTRIBUTES as u64);
    }

    /// Each record is cut into its own descriptors: stray bytes at the end
    /// of one do not shift those of the next (LASlib, IO-24).
    #[test]
    fn records_are_cut_one_by_one() {
        let mut first = descriptor(3, 0, "one", 0.0, 0.0);
        first.extend([0xEE; 8]);
        let mut second = descriptor(3, 0, "two", 0.0, 0.0);
        second.extend([0xEE; 3]);
        let third = descriptor(3, 0, "three", 0.0, 0.0);
        let mut warnings = Collector::default();
        let l = layout(&[&first, &second, &third], 20, 6, &|_| false, &mut warnings);
        assert_eq!(
            names(&l),
            [
                ("one", Decode::U16(20)),
                ("two", Decode::U16(22)),
                ("three", Decode::U16(24))
            ]
        );
        // The warnings name each record by its index.
        assert_eq!(
            kinds(warnings),
            [
                WarningKind::ExtraBytesLength {
                    record: 0,
                    length: 200
                },
                WarningKind::ExtraBytesLength {
                    record: 1,
                    length: 195
                }
            ]
        );
    }

    /// An unbacked typed descriptor whose name is taken, by an attribute
    /// read before it or by a reserved name, is dropped, not listed as read
    /// as 0: every attribute listed as read as 0 is in the layout.
    #[test]
    fn unbacked_attributes_with_taken_names_are_dropped() {
        let mut d = descriptor(3, 0, "b", 0.0, 0.0);
        for name in ["b", "Intensity", "v", "v"] {
            d.extend(descriptor(3, 0, name, 0.0, 0.0));
        }
        let mut warnings = Collector::default();
        let l = layout(&[&d], 20, 2, &|n| n == "Intensity", &mut warnings);
        assert_eq!(names(&l), [("b", Decode::U16(20)), ("v", Decode::Zero)]);
        assert_eq!(
            kinds(warnings),
            [WarningKind::ExtraBytesUnbacked {
                described: 10,
                held: 2,
                zero: vec!["v".into()],
                dropped: vec!["b".into(), "Intensity".into(), "v".into()],
                dropped_count: 3,
            }]
        );
    }

    #[test]
    fn names_taken_empty_or_without_scaling_are_carried_unread() {
        let mut d = descriptor(1, 0, "Intensity", 0.0, 0.0);
        d.extend(descriptor(1, 0, "v", 0.0, 0.0));
        d.extend(descriptor(1, 0, "v", 0.0, 0.0));
        d.extend(descriptor(1, 0, "", 0.0, 0.0));
        d.extend(descriptor(1, 0x08, "zero_scale", 0.0, 0.0));
        d.extend(descriptor(0, 0, "nothing", 0.0, 0.0));
        let mut warnings = Collector::default();
        let l = layout(&[&d], 20, 5, &|n| n == "Intensity", &mut warnings);
        let opaque = |offset, width| Decode::Opaque { offset, width };
        assert_eq!(
            names(&l),
            [
                ("extrabytes_0", opaque(20, 1)),
                ("v", Decode::U8(21)),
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
            kinds(warnings),
            [
                renamed("Intensity", "extrabytes_0"),
                renamed("v", "extrabytes_2"),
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
        let mut warnings = Collector::default();
        let l = layout(
            &[&descriptor(1, 0, "", 0.0, 0.0)],
            20,
            1,
            &|n| n == "extrabytes_0",
            &mut warnings,
        );
        assert_eq!(l[0].attribute.name(), "extrabytes_0_");
    }

    /// D120: an attribute named as an alias keeps its type, its scaling and
    /// its values under a generated name, and its own for a writer, wherever
    /// it stands; so do two of one alias. Opaque bytes named so get such a
    /// name too, so that no schema holds an alias.
    #[test]
    fn names_of_aliases_are_read_under_a_generated_name() {
        let mut d = descriptor(5, 0x18, "z", 0.5, 10.0);
        d.extend(descriptor(3, 0, "z", 0.0, 0.0));
        d.extend(descriptor(0, 3, "intensity", 0.0, 0.0));
        d.extend(descriptor(3, 0x08, "class", 0.0, 0.0)); // a scale of 0
        d.extend(descriptor(1, 0, "extrabytes_12", 0.0, 0.0));
        d.extend(descriptor(1, 0, "Red", 0.0, 0.0));
        d.extend(descriptor(10, 0, "nir", 0.0, 0.0)); // 13 to 21 of 14
        let mut warnings = Collector::default();
        let l = layout(&[&d], 20, 14, &|_| false, &mut warnings);
        let opaque = |offset, width| Decode::Opaque { offset, width };
        assert_eq!(
            names(&l),
            [
                ("extrabytes_0", Decode::U32(20)),
                ("extrabytes_4", Decode::U16(24)),
                ("extrabytes_6", opaque(26, 3)),
                ("extrabytes_9", opaque(29, 2)),
                ("extrabytes_12", Decode::U8(31)),
                // Byte 12, whose name an attribute before it has.
                ("extrabytes_12_", Decode::U8(32)),
                ("extrabytes_13", Decode::Zero),
                ("extrabytes_13_", opaque(33, 1)),
            ]
        );
        let z = &l[0].attribute;
        assert_eq!(z.storage(), StorageType::U32);
        assert_eq!(z.scaling(), Scaling::new(0.5, 10.0).unwrap());
        assert_eq!(z.name_in_file(), "z");
        assert_eq!(l[5].attribute.name_in_file(), "Red");
        assert_eq!(l[2].attribute.descriptor().unwrap()[..], d[384..576]);
        assert_eq!(l[2].attribute.name_in_file(), "intensity");
        assert_eq!(l[4].attribute.name_in_file(), "extrabytes_12");
        assert!(
            l.iter()
                .all(|e| canonical_of_alias(e.attribute.name()).is_none())
        );
        let alias = |name: &str, carried: &str, canonical, opaque| AliasRenamed {
            opaque,
            name: name.into(),
            carried_as: carried.into(),
            canonical,
        };
        assert_eq!(
            kinds(warnings),
            [
                WarningKind::ExtraBytesScaling {
                    name: "class".into(),
                    scale: 0f64.to_bits(),
                    offset: 0f64.to_bits()
                },
                WarningKind::ExtraBytesAliases {
                    renamed: vec![
                        alias("z", "extrabytes_0", "Z", false),
                        alias("z", "extrabytes_4", "Z", false),
                        alias("intensity", "extrabytes_6", "Intensity", true),
                        alias("class", "extrabytes_9", "Classification", true),
                        alias("Red", "extrabytes_12_", "R", false),
                        alias("nir", "extrabytes_13", "NIR", false),
                    ],
                    count: 6,
                },
                WarningKind::ExtraBytesUnbacked {
                    described: 21,
                    held: 14,
                    zero: vec!["extrabytes_13".into()],
                    dropped: vec![],
                    dropped_count: 0,
                },
            ]
        );
    }

    /// A generated name displaces no attribute that the file names so,
    /// before or after, whoever takes the generated one: an alias, a name of
    /// LAS, no name, or bytes that no descriptor covers.
    #[test]
    fn generated_names_give_way_to_those_of_the_file() {
        for first in ["z", "Intensity", ""] {
            let mut d = descriptor(1, 0, first, 0.0, 0.0);
            d.extend(descriptor(3, 0, "extrabytes_0", 0.0, 0.0));
            d.extend(descriptor(1, 0, "extrabytes_0_", 0.0, 0.0));
            d.extend(descriptor(1, 0, "extrabytes_5", 0.0, 0.0));
            let mut warnings = Collector::default();
            let whole = layout(&[&d], 20, 7, &|n| n == "Intensity", &mut warnings);
            let l = names(&whole);
            assert_eq!(l[0].0, "extrabytes_0__", "{first}");
            assert_eq!(
                l[1..4],
                [
                    ("extrabytes_0", Decode::U16(21)),
                    ("extrabytes_0_", Decode::U8(23)),
                    ("extrabytes_5", Decode::U8(24)),
                ]
            );
            assert_eq!(l[4].0, "extrabytes_5_");
            assert_eq!(whole[0].attribute.name_in_file(), first);
            assert_eq!(kinds(warnings).len(), 1);
        }
    }

    /// The warning of aliases names the first and counts the others, and says
    /// which have no value.
    #[test]
    fn the_warning_of_many_aliases_is_bounded() {
        let mut d = descriptor(0, 1, "i", 0.0, 0.0);
        for _ in 1..5_000 {
            d.extend(descriptor(1, 0, "z", 0.0, 0.0));
        }
        let mut warnings = Collector::default();
        let l = layout(&[&d], 20, 5_000, &|_| false, &mut warnings);
        assert_eq!(l.len(), 5_000);
        let warnings = warnings.finish(&crate::Location::Local("x".into()));
        assert_eq!(warnings.len(), 1);
        let text = warnings[0].to_string();
        assert!(text.len() < 1_200, "{}", text.len());
        assert!(
            text.ends_with("'z' (read as 'Z') as 'extrabytes_15'; and 4984 more"),
            "{text}"
        );
        assert_eq!(text.matches("without a value").count(), 1);
        assert!(
            text.contains("as 'extrabytes_0', opaque bytes without a value; 'z'"),
            "{text}"
        );
    }

    /// Names are compared exactly: these are none of lasR's.
    #[test]
    fn names_near_an_alias_are_kept() {
        for name in ["INTENSITY", "Class", "Z ", "zz", "Nir", "Time"] {
            let mut warnings = Collector::default();
            let d = descriptor(1, 0, name, 0.0, 0.0);
            let l = layout(&[&d], 20, 1, &|_| false, &mut warnings);
            assert_eq!(names(&l), [(name, Decode::U8(20))]);
            assert!(kinds(warnings).is_empty());
        }
    }

    /// Many descriptors make a layout in time linear in their number, with
    /// one attribute for those beyond the limit, and at most
    /// `MAX_WARNINGS_PER_KIND` warnings of a kind, then their count.
    #[test]
    fn many_descriptors() {
        use crate::warning::MAX_WARNINGS_PER_KIND;
        let mut d = Vec::new();
        for _ in 0..30_000 {
            d.extend(descriptor(1, 0, "same", 0.0, 0.0));
        }
        let mut warnings = Collector::default();
        let l = layout(&[&d], 20, 30_000, &|_| false, &mut warnings);
        assert_eq!(l.len(), MAX_DESCRIPTORS + 1);
        assert_eq!(l[MAX_DESCRIPTORS].attribute.name(), "extrabytes_5461");
        assert_eq!(l[0].attribute.name(), "same");
        let kinds = kinds(warnings);
        assert_eq!(kinds.len(), MAX_WARNINGS_PER_KIND + 2);
        assert!(kinds.contains(&WarningKind::ExtraBytesNotRead {
            count: 30_000,
            carried_as: Some("extrabytes_5461".into())
        }));
        assert_eq!(
            kinds.last(),
            Some(&WarningKind::Omitted {
                kind: "ExtraBytesRenamed",
                count: (MAX_DESCRIPTORS - 1 - MAX_WARNINGS_PER_KIND) as u64
            })
        );
    }
}
