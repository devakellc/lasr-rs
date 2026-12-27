//! The records of a written file (IO-23, IO-26): those of the source passed
//! through, the extra-bytes descriptors, the CRS and the LASzip record in the
//! place of those they replace.
//!
//! Which records lasR drops, and the descriptors it writes, are read in
//! `LASio.cpp` (GPL-3) and in the LASlib and LASzip vendored in lasR at
//! `c16f7aa9` (`lasreader_las.cpp`, LGPL-2.1; `lasattributer.hpp`,
//! Apache-2.0).

use std::collections::{HashMap, HashSet};

use lasrust_core::alias::canonical_of_alias;
use lasrust_core::attribute::{Attribute, EXTRA_BYTES_DESCRIPTOR, StorageType, extra_bytes_size};
use lasrust_core::crs::{
    Crs, CrsInfo, CrsKind, CrsSource, GEO_ASCII_PARAMS, GEO_DOUBLE_PARAMS, GEOGRAPHIC_TYPE,
    GEOKEY_DIRECTORY, LASF_PROJECTION, MAX_PARSED_WKT, MODEL_TYPE, PROJECTED_CS_TYPE, USER_DEFINED,
    VERTICAL_CS_TYPE, WKT_RECORD, epsg,
};
use lasrust_core::record::{Payload, Record};

use super::super::extra_bytes::{
    Described, LISTED, is_bare_from, is_made_of, text, typed_attribute, until_nul,
};
use super::super::format::{PointFormat, RESERVED_NAMES};
use super::super::laz::{LASZIP_RECORD, LASZIP_USER};
use super::super::records::{EXTRA_BYTES, LASF_SPEC};
use crate::warning::WarningKind;

/// The most bytes a variable-length record holds.
pub(super) const MAX_VLR: usize = u16::MAX as usize;
/// The descriptors that fit in one variable-length record.
const DESCRIPTORS_PER_RECORD: usize = MAX_VLR / EXTRA_BYTES_DESCRIPTOR;
/// The bytes of the name and of the description of a descriptor.
const TEXT_FIELD: usize = 32;
/// The record of the waveform data packets (LAS 1.4 R15).
const WAVEFORM_DATA: u16 = 65535;

/// A record made here, with a description.
fn made(user: &str, id: u16, extended: bool, description: &str, payload: Vec<u8>) -> Record {
    let mut record = Record::new(user, id, extended, payload);
    // The descriptions of this module are ASCII, shorter than the field.
    record.description[..description.len()].copy_from_slice(description.as_bytes());
    record
}

/// The LASzip record.
pub(super) fn laszip(payload: Vec<u8>) -> Record {
    made(LASZIP_USER, LASZIP_RECORD, false, "LASzip", payload)
}

fn is_keys(r: &Record) -> bool {
    r.user() == LASF_PROJECTION.as_bytes()
        && matches!(
            r.record_id,
            GEOKEY_DIRECTORY | GEO_DOUBLE_PARAMS | GEO_ASCII_PARAMS
        )
}

fn is_wkt(r: &Record) -> bool {
    r.is(LASF_PROJECTION, WKT_RECORD)
}

/// The CRS of a written file.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Projection {
    /// No CRS record.
    None,
    /// The GeoTIFF key records of the source, where they are.
    Source,
    /// GeoTIFF key records.
    Keys(Vec<Record>),
    /// A WKT record, extended when its payload needs it.
    Wkt(Record),
}

/// The CRS records of IO-26 for a file of formats 6 to 10 (`extended`) or 0
/// to 5, of a version below 1.4 when the pipeline asks for one (`old`), from
/// the CRS of its points and the records of their source.
pub(super) fn projection(
    crs: Option<&Crs>,
    source: &[Record],
    extended: bool,
    old: bool,
    warnings: &mut Vec<WarningKind>,
) -> Result<Projection, String> {
    let Some(crs) = crs else {
        return Ok(Projection::None);
    };
    match crs.source() {
        CrsSource::Wkt(wkt) => {
            let end = wkt.iter().position(|&b| b == 0).unwrap_or(wkt.len());
            let wkt = &wkt[..end];
            if wkt.iter().all(u8::is_ascii_whitespace) {
                // Declares nothing (D30).
                return Ok(Projection::None);
            }
            // The source held both and its WKT is the CRS (V52).
            if source.iter().any(is_keys)
                && source.iter().any(is_wkt)
                && Crs::from_las_records(source).as_ref() == Some(crs)
            {
                warnings.push(WarningKind::GeoKeysNotWritten);
            }
            // GDAL parses no longer one, and lasR and PDAL read a WKT with it.
            if !old && wkt.len() > MAX_PARSED_WKT {
                warnings.push(WarningKind::LongWkt {
                    length: wkt.len() as u64,
                });
            }
            if !old {
                return Ok(Projection::Wkt(wkt_record(wkt, source)));
            }
            // One that is too long to be parsed has no code (D75), whoever
            // made the CRS.
            let short = wkt.len() <= MAX_PARSED_WKT;
            let entry = crs
                .info()
                .horizontal
                .filter(|_| short)
                .and_then(epsg::lookup);
            let kind = entry.map(|e| e.kind);
            keys(crs.info(), kind, warnings)
                .map(Projection::Keys)
                .ok_or_else(|| {
                    let why = match entry {
                        Some(e) => format!("of EPSG:{}, which has no GeoTIFF key", e.code),
                        None if !short => {
                            format!("of {} bytes, too long to look for its code", wkt.len())
                        }
                        None => "without an EPSG code that lasrust knows".into(),
                    };
                    format!(
                        "its CRS is a WKT {why}, and only LAS 1.4 can hold a WKT: write it with \
                         version 4, or set the CRS with set_crs and the EPSG code of a projected \
                         or geographic CRS"
                    )
                })
        }
        CrsSource::GeoKeys(records) if !extended => {
            // Its keys too when it repeats some, which the CRS does not.
            let same = Crs::from_las_records(source).as_ref() == Some(crs);
            if same && source.iter().all(|r| !(is_keys(r) && r.extended)) {
                return Ok(Projection::Source);
            }
            // Every one that the source has, also those that its CRS does not
            // use: a source can hold several key directories.
            let mut records = if same {
                source.iter().filter(|r| is_keys(r)).cloned().collect()
            } else {
                records.clone()
            };
            // Ordinary records when all fit, as a WKT is. Else each stays what
            // it is, so that the first of a kind is the first still.
            let fits = |r: &Record| is_read(r) && r.payload.len() <= MAX_VLR as u64;
            if records.iter().all(fits) {
                records.iter_mut().for_each(|r| r.extended = false);
            } else if !same {
                for r in &mut records {
                    r.extended = !fits(r);
                }
            }
            Ok(Projection::Keys(records))
        }
        CrsSource::GeoKeys(_) | CrsSource::Codes { .. } => {
            let info = crs.info();
            if !extended {
                if let Some(records) = keys(info, info.horizontal_kind, warnings) {
                    return Ok(Projection::Keys(records));
                }
                // A geocentric CRS has no key: the WKT of the table.
                match crs.wkt() {
                    Some(_) if old => {
                        return Err(format!(
                            "its CRS, EPSG:{}, has no GeoTIFF key and needs a WKT record, which \
                             only LAS 1.4 can hold: write it with version 4",
                            info.code.unwrap_or_default()
                        ));
                    }
                    Some(_) => {}
                    None => {
                        warnings.push(WarningKind::CrsNotWritten {
                            reason: format!(
                                "its CRS, known only by {}, is not written: the EPSG table of \
                                 lasrust does not say of what kind it is",
                                codes(info)
                            ),
                        });
                        return Ok(Projection::None);
                    }
                }
            }
            match crs.wkt() {
                Some(wkt) => Ok(Projection::Wkt(wkt_record(wkt, source))),
                None => Err(format!(
                    "point formats 6 to 10 hold their CRS as a WKT, and no WKT is known for its \
                     CRS, known only by {}: set the CRS with set_crs and a WKT",
                    match crs.source() {
                        CrsSource::GeoKeys(_) => format!("GeoTIFF keys ({})", codes(info)),
                        _ => codes(info),
                    }
                )),
            }
        }
    }
}

/// The codes of a CRS, for messages.
fn codes(info: &CrsInfo) -> String {
    let codes: Vec<String> = [("horizontal", info.horizontal), ("vertical", info.vertical)]
        .into_iter()
        .filter_map(|(part, code)| Some(format!("the {part} EPSG code {}", code?)))
        .collect();
    if codes.is_empty() {
        "no EPSG code".into()
    } else {
        codes.join(" and ")
    }
}

/// The WKT record of a file: one NUL at the end, extended when it does not
/// fit in an ordinary record, with the description of the record of the
/// source it replaces.
fn wkt_record(wkt: &[u8], source: &[Record]) -> Record {
    let mut payload = wkt.to_vec();
    payload.push(0);
    let extended = payload.len() > MAX_VLR;
    let mut record = made(
        LASF_PROJECTION,
        WKT_RECORD,
        extended,
        "OGC Coordinate System WKT",
        payload,
    );
    if let Some(r) = source.iter().find(|r| is_wkt(r)) {
        record.reserved = r.reserved;
        record.description = r.description;
    }
    record
}

/// The GeoTIFF key records of the second form of IO-56, for a horizontal
/// part of the kind `kind`: key 3072 or 2048 with the code, and key 4096 with
/// that of the vertical part. `None` when there is no such key.
fn keys(
    info: &CrsInfo,
    kind: Option<CrsKind>,
    warnings: &mut Vec<WarningKind>,
) -> Option<Vec<Record>> {
    let key = |code: Option<u32>| {
        code.and_then(|c| u16::try_from(c).ok())
            .filter(|c| (1..USER_DEFINED).contains(c))
    };
    let (model, id) = match kind? {
        CrsKind::Projected => (1, PROJECTED_CS_TYPE),
        CrsKind::Geographic => (2, GEOGRAPHIC_TYPE),
        _ => return None,
    };
    let horizontal = key(info.horizontal)?;
    let vertical = key(info.vertical);
    if vertical.is_none() && info.kind == Some(CrsKind::Compound) {
        warnings.push(WarningKind::CrsNotWritten {
            reason: format!(
                "the vertical part of its CRS is not written: it has no EPSG code that a GeoTIFF \
                 key can hold; its horizontal part is, as EPSG:{horizontal}"
            ),
        });
    }
    let mut entries = vec![(MODEL_TYPE, model), (id, horizontal)];
    entries.extend(vertical.map(|v| (VERTICAL_CS_TYPE, v)));
    // Version 1, revision 1.0, which LAS 1.4 R15 asks for whatever the keys
    // (`wMinorRevision`, "Always 0"), where a GeoTIFF file is of revision 1.1
    // with a vertical CRS (IO-56).
    let mut words = vec![1, 1, 0, entries.len() as u16];
    for (id, value) in entries {
        words.extend([id, 0, 1, value]);
    }
    let payload = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    Some(vec![made(
        LASF_PROJECTION,
        GEOKEY_DIRECTORY,
        false,
        "GeoKeyDirectoryTag",
        payload,
    )])
}

/// The names and the descriptions a source gave the attributes of one name,
/// in its order, as their bytes: they are not always UTF-8.
type SourceText<'a> = HashMap<String, Vec<(&'a [u8], &'a [u8])>>;

fn source_text(source: &[Record]) -> SourceText<'_> {
    let mut out = SourceText::new();
    for payload in source
        .iter()
        .filter(|r| r.is(LASF_SPEC, EXTRA_BYTES))
        .filter_map(|r| r.payload.bytes())
    {
        for d in payload.as_chunks::<EXTRA_BYTES_DESCRIPTOR>().0 {
            out.entry(text(&d[4..36]))
                .or_default()
                .push((until_nul(&d[4..36]), until_nul(&d[160..192])));
        }
    }
    out
}

/// `text` as it fits in a field of 32 bytes: whole, else cut at a character
/// so that a NUL ends it, as lasR cuts it (`strncpy_las`).
fn cut(text: &str) -> &[u8] {
    let text = text.split('\0').next().unwrap_or_default();
    if text.len() <= TEXT_FIELD {
        return text.as_bytes();
    }
    let mut end = TEXT_FIELD - 1;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text.as_bytes()[..end]
}

/// Whether an attribute has the name of an alias in its file, for which a
/// reader gave it another (D120).
fn is_aliased(attribute: &Attribute) -> bool {
    let own = attribute.name_in_file();
    own != attribute.name() && canonical_of_alias(own).is_some()
}

/// The extra-bytes records of a written file.
#[derive(Debug)]
pub(super) enum Extra {
    /// Those of the source, as they are and where they are.
    Source,
    /// These, in their place.
    Made(Vec<Record>),
}

/// The extra-bytes records of a file whose points hold the attributes
/// `described` and after them `bare`, the bytes that no descriptor covers.
///
/// They are made from the attributes ([`descriptors`]), but for a source of
/// which not all descriptors were read (D166), as long as the bytes that the
/// others describe are among the points. When its extra bytes are all there as
/// they were, its records are copied; else the descriptors that were not read
/// follow those made, as their bytes follow. An extended record that was not
/// read cannot be cut so: it is left out, with a warning.
///
/// Nor are they written, with a warning, when the points come from several
/// sources, `source` being the records of the first: two whose schemas are
/// equal may differ in what was not read (D174).
///
/// `most` descriptors were read: [`MAX_DESCRIPTORS`](super::MAX_DESCRIPTORS),
/// but in tests.
pub(super) fn extra(
    most: usize,
    described: &[&Attribute],
    bare: &[&Attribute],
    source: &[Record],
    single_source: bool,
    warnings: &mut Vec<WarningKind>,
) -> Result<Extra, String> {
    let found = Described::of(source.iter());
    let read: Vec<_> = found.all().take(most).collect();
    let mut rest = found.all().skip(most).peekable();
    let at = read.iter().map(|d| extra_bytes_size(d)).sum();
    let has_rest = (rest.peek().is_some() || found.unread)
        && matches!(bare, [bytes] if is_bare_from(bytes, at));
    let mut others = Vec::new();
    if has_rest && !single_source {
        let end = at + bare.iter().map(|b| b.storage().size()).sum::<usize>();
        warnings.extend(not_written(true, held(rest, at, end), found.unread));
    } else if has_rest {
        let of_bytes = read.iter().filter(|d| extra_bytes_size(d) > 0);
        if of_bytes.clone().count() == described.len()
            && of_bytes.zip(described).all(|(d, a)| is_made_of(a, d))
        {
            return Ok(Extra::Source);
        }
        if found.unread {
            warnings.extend(not_written(false, std::iter::empty(), true));
        }
        others.extend(rest);
    }
    // A name of a descriptor that was not read, which one of an attribute that
    // a stage added would hide.
    let name = |d: &[u8; EXTRA_BYTES_DESCRIPTOR]| text(&d[4..36]);
    let mut hidden: HashSet<String> = others.iter().copied().map(name).collect();
    read.iter().for_each(|d| {
        hidden.remove(&name(d));
    });
    if let Some(a) = described
        .iter()
        .find(|a| a.descriptor().is_none() && hidden.contains(&text(cut(a.name_in_file()))))
    {
        return Err(format!(
            "the attribute '{}' would be written under the name of one that its source describes \
             after the first {most}, the most that are read, and whose bytes are \
             copied: give it another name",
            a.name()
        ));
    }
    let records = descriptors(described, source, warnings)?;
    let count = described.len() + others.len();
    if described.len() > most {
        // Attributes of the points that a reader will not find.
        let read = &described[..most];
        let at: usize = read.iter().map(|a| a.storage().size()).sum();
        warnings.push(WarningKind::ExtraBytesNotRead {
            count: count as u64,
            carried_as: Some(format!("extrabytes_{at}")),
        });
    }
    if others.is_empty() {
        return Ok(Extra::Made(records));
    }
    let mut all: Vec<u8> = Vec::with_capacity(count * EXTRA_BYTES_DESCRIPTOR);
    records
        .iter()
        .filter_map(|r| r.payload.bytes())
        .for_each(|p| all.extend(p));
    others.iter().for_each(|d| all.extend(*d));
    let records = all.chunks(DESCRIPTORS_PER_RECORD * EXTRA_BYTES_DESCRIPTOR);
    Ok(Extra::Made(records.map(extra_record).collect()))
}

/// The records of a source whose extra-bytes records are copied, where the
/// descriptors of the attributes `changed` have no minimum, maximum and no-data
/// value any more: a stage wrote other values. `described` are the attributes
/// of the descriptors, in their order.
pub(super) fn without_ranges(
    source: &[Record],
    described: &[&Attribute],
    changed: &[String],
) -> Vec<Record> {
    let from_extended = {
        let own = Described::of(source.iter().filter(|r| !r.extended));
        own.all().next().is_none()
    };
    let mut attributes = described.iter();
    let mut records = source.to_vec();
    let own = records
        .iter_mut()
        .filter(|r| r.extended == from_extended && r.is(LASF_SPEC, EXTRA_BYTES));
    for record in own {
        let Payload::Bytes(payload) = &mut record.payload else {
            // Those after it describe what is not known.
            break;
        };
        for d in payload.as_chunks_mut::<EXTRA_BYTES_DESCRIPTOR>().0 {
            if extra_bytes_size(d) == 0 {
                continue;
            }
            let Some(attribute) = attributes.next() else {
                return records;
            };
            if changed.iter().any(|name| name == attribute.name()) {
                d[3] &= !0x07;
                d[40..112].fill(0);
            }
        }
    }
    records
}

/// The warning of the attributes, opaque bytes in the points, that a reader of
/// the written file finds under their own names, with their values: those of a
/// source that gives a name twice, of which a stage removed the first (IO-23).
/// None when there is none, as for every copy of a source, whose reader would
/// have found them too.
pub(super) fn returned(described: &[&Attribute]) -> Option<WarningKind> {
    let mut seen = HashSet::new();
    let (mut names, mut count) = (Vec::new(), 0);
    for attribute in described {
        let Some(d) = attribute.descriptor() else {
            seen.insert(text(cut(attribute.name_in_file())));
            continue;
        };
        let name = text(&d[4..36]);
        let is_read = (1..=10).contains(&d[2])
            && !name.is_empty()
            && !RESERVED_NAMES.contains(&name.as_str())
            && canonical_of_alias(&name).is_none()
            && !seen.contains(&name)
            && typed_attribute(d, d[2], d[3], &name).is_ok();
        if is_read {
            if names.len() < LISTED {
                names.push(name.clone());
            }
            count += 1;
        }
        seen.insert(name);
    }
    (count > 0).then_some(WarningKind::AttributesReturn { names, count })
}

/// The warning of the attributes that PDAL takes for dimensions of its own,
/// with the descriptors in `records`, in a LAS 1.4 file of the format `format`
/// (D141). PDAL 2.9 was run in the reference image on LAS 1.4 files of formats
/// 3, 6, 7 and 8, each with one extra-bytes attribute, named as each alias of
/// appendix A of the specification, each canonical name and some others: it
/// compares names without regard to case with those of its own dimensions, and
/// the values of the attribute replace the dimension's. It takes no other
/// alias; `time` becomes a dimension that no LAS file has. A descriptor of type
/// 0 is not taken, nor any attribute of an older file (V93).
pub(super) fn taken_by_pdal(records: &[Record], format: PointFormat) -> Option<WarningKind> {
    let is_dimension = |name: &str| match name {
        "x" | "y" | "z" | "intensity" | "returnnumber" | "numberofreturns" | "classification"
        | "class" | "synthetic" | "keypoint" | "withheld" | "overlap" | "userdata"
        | "user_data" | "pointsourceid" | "edgeofflightline" | "scandirectionflag"
        | "scanangle" | "scananglerank" => true,
        "gpstime" => format.has_gps_time(),
        "red" | "green" | "blue" => format.has_rgb(),
        "scanchannel" => format.is_extended(),
        "infrared" => format.has_nir(),
        _ => false,
    };
    let mut names: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for d in Described::of(records.iter()).all() {
        let name = text(&d[4..36]);
        if (1..=10).contains(&d[2])
            && is_dimension(&name.to_ascii_lowercase())
            && seen.insert(name.clone())
            && names.len() < LISTED
        {
            names.push(name);
        }
    }
    let count = seen.len() as u64;
    (count > 0).then_some(WarningKind::AttributesOfPdal { names, count })
}

/// Those of the descriptors, which describe the extra bytes from byte `at`,
/// that describe any byte, all of them before byte `end`.
fn held<'a>(
    descriptors: impl Iterator<Item = &'a [u8; EXTRA_BYTES_DESCRIPTOR]>,
    mut at: usize,
    end: usize,
) -> impl Iterator<Item = &'a [u8; EXTRA_BYTES_DESCRIPTOR]> {
    descriptors.filter(move |d| {
        let size = extra_bytes_size(d);
        at += size;
        size > 0 && at <= end
    })
}

/// The warning that these descriptors are not written, and when `record`, nor
/// an extended record of them that was not read; none when there is neither.
fn not_written<'a>(
    merged: bool,
    descriptors: impl Iterator<Item = &'a [u8; EXTRA_BYTES_DESCRIPTOR]>,
    record: bool,
) -> Option<WarningKind> {
    let (mut names, mut count) = (Vec::new(), 0);
    for d in descriptors {
        if names.len() < LISTED {
            names.push(text(&d[4..36]));
        }
        count += 1;
    }
    (count > 0 || record).then_some(WarningKind::ExtraBytesNotWritten {
        merged,
        names,
        count,
        record,
    })
}

/// An extra-bytes record of these descriptors.
fn extra_record(payload: &[u8]) -> Record {
    made(
        LASF_SPEC,
        EXTRA_BYTES,
        false,
        "Extra Bytes",
        payload.to_vec(),
    )
}

/// The extra-bytes records of the attributes `described`, in their order, as
/// many records as their descriptors need, none for no attribute. Each is
/// written under the name it has in its file, which is not always its name in
/// the schema (D120). A name longer than its field is cut, with a warning
/// (D60).
///
/// A typed attribute must be the first descriptor of its name: a reader
/// gives the name to the first (D34), and lasR shows the values of the last
/// under it (V67), so that no order of two descriptors of one name is read
/// alike by both. What would make two is refused, but for a source that held
/// them so and whose typed attribute is the first still: it is copied as it
/// was.
///
/// Those that a reader found under one alias are all written under it: it
/// gives each a name of its own again, in whatever order they stand, and no
/// value goes to another (D127). One that has the name of the alias in the
/// schema is none of them, and is refused beside them.
fn descriptors(
    described: &[&Attribute],
    source: &[Record],
    warnings: &mut Vec<WarningKind>,
) -> Result<Vec<Record>, String> {
    let source = source_text(source);
    // The names as they are read back, whose they are, and whether they were
    // cut.
    let mut names: HashMap<String, (&Attribute, bool)> = HashMap::new();
    let same = |a: &Attribute, b: &Attribute, written: &str| {
        format!(
            "the attributes '{}' and '{}' would both be written under the name '{written}', and \
             the values of one be read for the other: give one another name",
            a.name(),
            b.name()
        )
    };
    let mut out = Vec::new();
    for group in described.chunks(DESCRIPTORS_PER_RECORD) {
        let mut payload = Vec::with_capacity(group.len() * EXTRA_BYTES_DESCRIPTOR);
        for attribute in group {
            if let Some(d) = attribute.descriptor() {
                payload.extend_from_slice(d);
                let written = text(&d[4..36]);
                match names.get(&written) {
                    Some((other, true)) => return Err(same(other, attribute, &written)),
                    Some(_) => {}
                    None => {
                        names.insert(written, (attribute, false));
                    }
                }
                continue;
            }
            let own = attribute.name_in_file();
            // Only a stage gives such a name: a reader never does.
            if own.is_empty() || own.contains('\0') {
                return Err(format!(
                    "the name {own:?} of an attribute is empty or holds a NUL, which ends a name \
                     in a LAS file: give it another"
                ));
            }
            // The typed attribute of a name is the first of the source, but
            // of an alias each is one: the description tells which.
            let held = source.get(own).map(Vec::as_slice).unwrap_or_default();
            let known = if is_aliased(attribute) {
                held
            } else {
                &held[..held.len().min(1)]
            };
            let is_own = |(_, d): &&(&[u8], &[u8])| text(d) == attribute.description();
            let (name, description) = match (known.iter().find(is_own), known.first()) {
                (Some(&found), _) => found,
                (None, Some(&(name, _))) => (name, cut(attribute.description())),
                (None, None) => (cut(own), cut(attribute.description())),
            };
            let written = text(name);
            let is_cut = written != own;
            if let Some((other, _)) = names.get(&written)
                && !(is_aliased(attribute) && is_aliased(other))
            {
                return Err(same(other, attribute, &written));
            }
            if is_cut {
                warnings.push(WarningKind::AttributeNameCut {
                    name: own.to_owned(),
                    written: written.clone(),
                });
            }
            names.entry(written).or_insert((attribute, is_cut));
            payload.extend_from_slice(&typed(attribute, name, description));
        }
        out.push(extra_record(&payload));
    }
    Ok(out)
}

/// The descriptor of a typed attribute (IO-23), as lasR writes it: option
/// bit 3 with a scale other than 1 and bit 4 with an offset other than 0, in
/// the first of three slots; the other slots 1 and 0; no-data, minimum,
/// maximum and reserved bytes 0.
fn typed(attribute: &Attribute, name: &[u8], description: &[u8]) -> [u8; EXTRA_BYTES_DESCRIPTOR] {
    let mut d = [0; EXTRA_BYTES_DESCRIPTOR];
    d[2] = match attribute.storage() {
        StorageType::U8 => 1,
        StorageType::I8 => 2,
        StorageType::U16 => 3,
        StorageType::I16 => 4,
        StorageType::U32 => 5,
        StorageType::I32 => 6,
        StorageType::U64 => 7,
        StorageType::I64 => 8,
        StorageType::F32 => 9,
        StorageType::F64 => 10,
        // Opaque bytes are not described here.
        StorageType::Bytes(_) => 0,
    };
    let scaling = attribute.scaling();
    let mut scales = [1.0; 3];
    let mut offsets = [0.0; 3];
    if scaling.scale() != 1.0 {
        d[3] |= 0x08;
        scales[0] = scaling.scale();
    }
    if scaling.offset() != 0.0 {
        d[3] |= 0x10;
        offsets[0] = scaling.offset();
    }
    d[4..4 + name.len()].copy_from_slice(name);
    for (i, v) in scales.iter().chain(&offsets).enumerate() {
        d[112 + 8 * i..120 + 8 * i].copy_from_slice(&v.to_le_bytes());
    }
    d[160..160 + description.len()].copy_from_slice(description);
    d
}

/// Whether lasrust drops a record of a source: those that describe how the
/// source is stored (LASzip, COPC), LAStools' own below 2000 and its tile
/// record, which LASlib drops too, and waveform data (DM-4).
fn is_dropped(r: &Record) -> bool {
    let user = r.user();
    user == LASZIP_USER.as_bytes()
        // The info record, the hierarchy, and the extents of early files.
        || (user == b"copc" && matches!(r.record_id, 1 | 1000 | 10_000))
        || (user == b"LAStools" && r.record_id < 2000)
        || user == b"lastools tile"
        || r.is(LASF_SPEC, WAVEFORM_DATA)
}

/// The variable-length records and the extended ones of a written file, in
/// order: those of the source, each rebuilt record in the place of the first
/// it replaces, then those that replace none in the order extra bytes, CRS,
/// LASzip.
pub(super) fn assemble(
    source: &[Record],
    extra: Extra,
    projection: Projection,
    laszip: Option<Record>,
) -> (Vec<Record>, Vec<Record>) {
    let wkt_written = matches!(projection, Projection::Wkt(_));
    let in_place = projection == Projection::Source;
    let crs = match projection {
        Projection::None | Projection::Source => Vec::new(),
        Projection::Keys(records) => records,
        Projection::Wkt(record) => vec![record],
    };
    // The place of the CRS: the first record of its own form, else the first
    // of the other form.
    let place = |extended: bool| {
        let of =
            |f: fn(&Record) -> bool| source.iter().position(|r| r.extended == extended && f(r));
        if wkt_written {
            of(is_wkt).or(of(is_keys))
        } else {
            of(is_keys).or(of(is_wkt))
        }
    };
    let split = |extended: bool| -> (Option<usize>, Vec<Record>) {
        let of_kind = |r: &&Record| r.extended == extended;
        (
            place(extended),
            crs.iter().filter(of_kind).cloned().collect(),
        )
    };
    let (crs_at, mut crs_vlrs) = split(false);
    let (crs_extended_at, mut crs_evlrs) = split(true);
    let extra_in_place = matches!(extra, Extra::Source);
    let mut extra = match extra {
        Extra::Source => Vec::new(),
        Extra::Made(records) => records,
    };
    let mut laszip = laszip;
    let mut vlrs = Vec::new();
    let mut evlrs = Vec::new();
    for (i, r) in source.iter().enumerate() {
        let out = if r.extended { &mut evlrs } else { &mut vlrs };
        if is_wkt(r) || is_keys(r) {
            if in_place && is_keys(r) {
                out.push(r.clone());
            } else if !r.extended && crs_at == Some(i) {
                out.append(&mut crs_vlrs);
            } else if r.extended && crs_extended_at == Some(i) {
                out.append(&mut crs_evlrs);
            }
        } else if r.is(LASF_SPEC, EXTRA_BYTES) {
            if extra_in_place {
                out.push(r.clone());
            } else if !r.extended {
                out.append(&mut extra);
            }
        } else if !r.extended && r.is(LASZIP_USER, LASZIP_RECORD) {
            out.extend(laszip.take());
        } else if !(is_dropped(r) || wkt_written && r.is("liblas", WKT_RECORD)) {
            out.push(r.clone());
        }
    }
    vlrs.append(&mut extra);
    vlrs.append(&mut crs_vlrs);
    vlrs.extend(laszip);
    evlrs.append(&mut crs_evlrs);
    (vlrs, evlrs)
}

/// The header of a record as the file holds it.
pub(super) fn header(record: &Record) -> Vec<u8> {
    let mut out = Vec::with_capacity(60);
    out.extend(record.reserved.to_le_bytes());
    out.extend(record.user_id);
    out.extend(record.record_id.to_le_bytes());
    if record.extended {
        out.extend(record.payload.len().to_le_bytes());
    } else {
        // At most `MAX_VLR`, which the plan checks.
        out.extend((record.payload.len() as u16).to_le_bytes());
    }
    out.extend(record.description);
    out
}

/// What a message calls a record.
pub(super) fn name(record: &Record) -> String {
    format!(
        "{} {}",
        String::from_utf8_lossy(record.user()),
        record.record_id
    )
}

/// Whether the payload of a record was read.
pub(super) fn is_read(record: &Record) -> bool {
    matches!(record.payload, Payload::Bytes(_))
}
