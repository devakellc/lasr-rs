//! Variable-length records (VLRs), read with the header, and extended ones
//! (EVLRs), read from the end of the file when someone asks for them
//! (IO-23, IO-33).
//!
//! VLRs are read as LASlib reads them (`LASreaderLAS::open` in
//! `lasreader_las.cpp` of the LASlib vendored in lasR at `c16f7aa9`,
//! LGPL-2.1): a header that counts more records than fit before the point
//! data gives the records that fit, and a record whose payload runs past the
//! start of the point data is cut there, each with a warning (IO-24). The
//! payload of an EVLR is read only when it holds a CRS (DM-35) or extra-bytes
//! descriptors; the others stay in the file ([`Payload::Unread`]) until a
//! writer needs them. A count of EVLRs or a payload that runs past the end
//! of the file is an error, as in LASlib. EVLRs are read from a source whose
//! length is not known as well: only the header of each record, and the
//! payloads read, must be in the file.

use std::ops::Range;

use lasr_core::crs::{GeoKeyDirectory, LASF_PROJECTION};
use lasr_core::record::{Payload, Record};

use super::header::Le;
use crate::error::Error;
use crate::source::ByteSource;
use crate::warning::{Collector, WarningKind};

/// The bytes of the header of a VLR.
pub(crate) const VLR_HEADER: usize = 54;
/// The bytes of the header of an EVLR.
pub(crate) const EVLR_HEADER: u64 = 60;
/// The user ID of the records of the LAS specification, among them the
/// extra-bytes descriptors (record 4).
pub(crate) const LASF_SPEC: &str = "LASF_Spec";
/// The record ID of the extra-bytes descriptors.
pub(crate) const EXTRA_BYTES: u16 = 4;
/// How many bytes of extended records are read at once when their headers
/// are listed: the headers that lie in that window cost one request.
const EVLR_WINDOW: u64 = 64 << 10;

/// Whether the payload of an extended record is read when it is listed:
/// the records of a CRS and the extra-bytes descriptors.
fn read_eagerly(user: &[u8], record_id: u16) -> bool {
    user == LASF_PROJECTION.as_bytes() || (user == LASF_SPEC.as_bytes() && record_id == EXTRA_BYTES)
}

/// Reads the VLRs that `bytes`, the first bytes of the file, hold from
/// `header_size` to `offset_to_point_data`, which `bytes` must reach.
pub(crate) fn parse_vlrs(
    bytes: &[u8],
    header_size: u16,
    offset_to_point_data: u32,
    declared: u32,
    warnings: &mut Collector,
) -> Vec<Record> {
    let end = offset_to_point_data as usize;
    let mut at = usize::from(header_size);
    // The count comes from the file: the records are made as they are read,
    // never allocated by it.
    let mut records = Vec::new();
    for index in 0..declared {
        if end - at < VLR_HEADER {
            warnings.push(WarningKind::MissingRecords {
                declared,
                present: index,
            });
            break;
        }
        let b = Le(&bytes[at..]);
        let length = b.u16(20);
        let room = end - at - VLR_HEADER;
        let kept = if usize::from(length) > room {
            // Less than 2^16, since it is less than `length`.
            let kept = room as u16;
            warnings.push(WarningKind::RecordCut {
                index,
                length,
                kept,
            });
            kept
        } else {
            length
        };
        let data = at + VLR_HEADER;
        records.push(Record {
            reserved: b.u16(0),
            user_id: b.array(2),
            record_id: b.u16(18),
            description: b.array(22),
            extended: false,
            payload: Payload::Bytes(bytes[data..data + usize::from(kept)].to_vec()),
        });
        at = data + usize::from(kept);
    }
    records
}

/// The warning of a GeoTIFF key directory that counts more keys than it
/// holds (IO-24), when `record` is one.
pub(crate) fn geokeys_warning(record: &Record) -> Option<WarningKind> {
    if !record.is(LASF_PROJECTION, lasr_core::crs::GEOKEY_DIRECTORY) {
        return None;
    }
    let directory = GeoKeyDirectory::parse(record.payload.bytes()?).ok()?;
    // At most `declared`, which is a u16.
    let held = directory.keys().len() as u16;
    (held < directory.declared()).then_some(WarningKind::GeoKeysTruncated {
        declared: directory.declared(),
        held,
    })
}

/// Reads the `count` extended records that start at `start`: their headers,
/// and the payloads that [`read_eagerly`] names. The length of the file is
/// the source's when it is known; else a record is found when its header is
/// there. Headers are read 64 KiB at a time, and a window may be short at
/// the end of the file.
pub(crate) fn read_evlrs(
    source: &dyn ByteSource,
    start: u64,
    count: u32,
    invalid: &dyn Fn(Option<u64>, String) -> Error,
) -> Result<Vec<Record>, Error> {
    let mut window: (u64, Vec<u8>) = (0, Vec::new());
    let ends = |window: &(u64, Vec<u8>)| window.0 + window.1.len() as u64;
    let mut records = Vec::new();
    let mut at = start;
    for index in 0..count {
        let beyond = |length: u64| {
            invalid(
                Some(at),
                format!(
                    "the header counts {count} extended records; record {index} would start at \
                     byte {at}, and the file ends at {length}"
                ),
            )
        };
        let header_end = at
            .checked_add(EVLR_HEADER)
            .ok_or_else(|| beyond(u64::MAX))?;
        if let Some(length) = source.length()
            && header_end > length
        {
            return Err(beyond(length));
        }
        if !(window.0 <= at && header_end <= ends(&window)) {
            window = (at, source.read(at..at.saturating_add(EVLR_WINDOW))?);
            if (window.1.len() as u64) < EVLR_HEADER {
                return Err(beyond(at + window.1.len() as u64));
            }
        }
        // Within the window, whose length fits in usize.
        let b = Le(&window.1[(at - window.0) as usize..]);
        let payload_length = b.u64(20);
        let past = |length: u64| {
            invalid(
                Some(at + 20),
                format!(
                    "extended record {index} holds {payload_length} bytes, which run past the \
                     end of the file at {length}"
                ),
            )
        };
        let payload_end = header_end
            .checked_add(payload_length)
            .ok_or_else(|| past(u64::MAX))?;
        if let Some(length) = source.length()
            && payload_end > length
        {
            return Err(past(length));
        }
        let user_id: [u8; 16] = b.array(2);
        let record_id = b.u16(18);
        let mut record = Record {
            reserved: b.u16(0),
            user_id,
            record_id,
            description: b.array(28),
            extended: true,
            payload: Payload::Unread {
                offset: header_end,
                length: payload_length,
            },
        };
        if read_eagerly(record.user(), record_id) {
            let bytes = if payload_end <= ends(&window) {
                let from = (header_end - window.0) as usize;
                window.1[from..from + payload_length as usize].to_vec()
            } else {
                read_exact(
                    source,
                    header_end..payload_end,
                    invalid,
                    "an extended record",
                )?
            };
            record.payload = Payload::Bytes(bytes);
        }
        records.push(record);
        at = payload_end;
    }
    Ok(records)
}

/// The bytes of `range`, all of them: fewer is an error that names `what`.
pub(crate) fn read_exact(
    source: &dyn ByteSource,
    range: Range<u64>,
    invalid: &dyn Fn(Option<u64>, String) -> Error,
    what: &str,
) -> Result<Vec<u8>, Error> {
    let bytes = source.read(range.clone())?;
    if (bytes.len() as u64) < range.end - range.start {
        return Err(invalid(
            Some(range.start + bytes.len() as u64),
            format!(
                "the file ends within {what}: bytes {} to {} were asked for, {} were read",
                range.start,
                range.end - 1,
                bytes.len()
            ),
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vlr(user: &str, id: u16, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(0u16.to_le_bytes());
        let mut u = [0u8; 16];
        u[..user.len()].copy_from_slice(user.as_bytes());
        out.extend(u);
        out.extend(id.to_le_bytes());
        out.extend((payload.len() as u16).to_le_bytes());
        out.extend([b'd'; 32]);
        out.extend(payload);
        out
    }

    #[test]
    fn records_that_do_not_fit_are_left_out_or_cut() {
        let mut bytes = vec![0u8; 10];
        bytes.extend(vlr("a", 1, &[1, 2, 3]));
        bytes.extend(vlr("b", 2, &[4; 10]));
        let end = bytes.len() as u32;
        let kinds = |w: Collector| -> Vec<WarningKind> {
            w.finish(&crate::Location::Local("x".into()))
                .into_iter()
                .map(|w| w.kind)
                .collect()
        };
        let mut warnings = Collector::default();
        let records = parse_vlrs(&bytes, 10, end, 2, &mut warnings);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].payload.bytes(), Some(&[1u8, 2, 3][..]));
        assert!(records[1].is("b", 2));
        assert_eq!(records[1].description(), [b'd'; 32]);
        assert!(kinds(warnings).is_empty());
        // Counted 5, 2 present.
        let mut warnings = Collector::default();
        let records = parse_vlrs(&bytes, 10, end, 5, &mut warnings);
        assert_eq!(records.len(), 2);
        assert_eq!(
            kinds(warnings),
            [WarningKind::MissingRecords {
                declared: 5,
                present: 2
            }]
        );
        // The second runs 4 bytes past the point data: cut.
        let mut warnings = Collector::default();
        let records = parse_vlrs(&bytes, 10, end - 4, 2, &mut warnings);
        assert_eq!(records[1].payload.bytes(), Some(&[4u8; 6][..]));
        assert_eq!(
            kinds(warnings),
            [WarningKind::RecordCut {
                index: 1,
                length: 10,
                kept: 6
            }]
        );
    }
}
