//! The body of the fuzz target of the LAZ reader (QR-8, IO-28 to IO-30): a
//! LAZ file opened from arbitrary bytes, its units listed from its chunk
//! table, and its points read and decoded, through the public interface of
//! `lasrust-io` on bytes in memory.
//!
//! The property is that nothing panics, hangs or allocates out of proportion
//! to what is asked for and to the input, and that what the reader gives
//! holds together: the units give the records of the file one after the
//! other, from bytes one after the other within it; a range gives the points
//! that a longer read gives, a selection those of its attributes; a unit
//! decoded from bytes in memory gives what reading it gives; every message
//! names the file.
//!
//! It compares the reader with itself, so it cannot see a wrong value that
//! every read gives: a layer that is never decoded, or an item decoded with
//! the code of another version. The tests of `lasrust-io` against LAS twins and
//! against what laszip decompresses are for those (`tests/las/laz.rs`).
//!
//! What a LAZ file decodes to is no measure of its size: a valid file holds
//! hundreds of points a byte, and a header may count 4,096 (D43), a thousand
//! million for the longest input. A caller reads by batches (EN-27), and so
//! does this body: it asks for at most [`BATCH`] points at once, and for
//! points at most [`DEPTH`] deep in their unit, since a unit decodes from
//! its first point. Each read has a budget made of what was asked for, of
//! the input, and of the models of the decoder ([`reading`]).
//!
//! Compiled into the tests of `lasrust-io` too, as `las.rs` is, from which it
//! takes the sources of the input and the check of a selection.

use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use lasrust_core::attribute::Scaling;
use lasrust_core::cloud::PointCloud;
use lasrust_io::Error;
use lasrust_io::las::{LasFile, Selected, Selection, Unit, UnitCursor};

use super::budget::{Budget, Meter};
use super::las::{Discard, NAME, OPEN, check_error, compare, opening, select, sources};

/// The most points a read asks for.
pub(super) const BATCH: u64 = 1000;

/// How deep in its unit the last read of a unit starts: beyond 65,536
/// points, so that a reader that holds the records before a range, or a
/// block sized from a count, holds many times what was asked for.
const DEPTH: u64 = 70_000;

/// The extra bytes of a record that the reader accepts (D48).
const EXTRA_BYTES: usize = 4096;

/// Of listing the units: an entry and a unit for each chunk, of 20 bytes at
/// least, in lists that grow, and 65 KB for the models of the chunk table.
/// The most measured is 7 a byte (`fuzz/seeds/budget_laz_units.laz`).
const UNITS: Budget = Budget::new(16).with_fixed(128 << 10);

/// The budget of a read of `asked` points of a file: 12 times the input, as
/// for an uncompressed one, for its bytes and the schema of its points; for
/// each point asked for, its record twice (the records grow into a new
/// block, then become columns) and the 16 attributes of 8 bytes that may
/// read as 0 (D39); the models of the decoder for each extra byte of a
/// record, for each of four scanner channels in formats 6 to 10, and no more
/// than for the extra bytes that are accepted; and what a chunk costs
/// whatever it holds: a block of 1 MiB of records decoded and not kept, and
/// the models of the other fields, and a first step of 1 MiB for a layer
/// whose size lies. The most measured of the models is 3.1 MB, for a chunk of
/// format 10 that meets four channels.
pub(super) fn reading(file: &LasFile, asked: u64) -> Budget {
    let record = usize::from(file.record_length());
    let extra = usize::from(file.header().extra_bytes()).min(EXTRA_BYTES);
    let channels = if file.header().point_format().is_extended() {
        4
    } else {
        1
    };
    let points = asked as usize * (2 * record + 160);
    Budget::new(12).with_fixed((6 << 20) + points + 2600 * channels * extra)
}

/// Opens `data` as a LAZ file, lists its units and reads points of some of
/// them. Returns whether it opened as a LAZ file, from the source whose
/// length is known, and every read succeeded.
pub fn read(data: &[u8], meter: Meter) -> bool {
    let mut read = false;
    for (known, source) in sources(data) {
        match opening(data).run(meter, "opening", data.len(), || LasFile::open(source)) {
            Ok(file) if file.is_compressed() => {
                let whole = read_units(&Arc::new(file), known, data, meter);
                read |= known && whole;
            }
            Ok(_) => {}
            Err(e) => check_error(&e, data.len(), meter),
        }
    }
    read
}

/// Lists the units of a file and reads points of some. Returns whether all
/// succeeded.
fn read_units(file: &Arc<LasFile>, known: bool, data: &[u8], meter: Meter) -> bool {
    let units = UNITS.run(meter, "listing the units", data.len(), || file.units());
    let units = match units {
        Ok(units) => units.expect("the units of a LAZ file"),
        Err(e) => {
            check_error(&e, data.len(), meter);
            let all = select(file, None, data.len(), meter);
            // The points need the units, but none is asked for.
            if file.point_count() > 0 {
                assert!(ask(file, 0..1, &all, data, meter).is_err(), "no unit");
            }
            return false;
        }
    };
    check_units(file, units, known.then_some(data.len() as u64));
    OPEN.run(meter, "printing the units and warnings", data.len(), || {
        for unit in units.iter().take(100) {
            let _ = write!(Discard, "{unit:?}");
        }
        for warning in file.warnings() {
            let text = warning.to_string();
            assert!(text.starts_with(NAME), "no name in the warning: {text}");
            let _ = write!(Discard, "{warning:?}");
        }
    });
    if !known {
        // Listing the units asks the source for its length; reading does not.
        return false;
    }
    let all = select(file, None, data.len(), meter);
    if units.is_empty() {
        return ask(file, 0..0, &all, data, meter).is_ok();
    }
    // The first and the last: the others are chunks as the first.
    let mut picked = vec![0, units.len() - 1];
    picked.dedup();
    let mut whole = true;
    for i in picked {
        whole &= read_unit(file, &units[i], &all, data, meter);
    }
    // Across a boundary, where the first unit is not too long to decode, for
    // half the inputs.
    if let [first, second, ..] = units
        && first.len() <= DEPTH
        && data.len().is_multiple_of(2)
    {
        let at = first.records().end;
        let range = at.saturating_sub(5)..at + second.len().min(5);
        whole &= ask(file, range, &all, data, meter).is_ok();
    }
    whole
}

/// The units of a file give its records, from the first to the count, from
/// bytes one after the other.
fn check_units(file: &LasFile, units: &[Unit], length: Option<u64>) {
    let mut record = 0;
    let mut byte = u64::from(file.header().offset_to_point_data());
    for unit in units {
        let (records, bytes) = (unit.records(), unit.bytes());
        assert_eq!(records.start, record, "the units leave records out");
        assert!(!unit.is_empty(), "a unit without records");
        assert!(bytes.start >= byte && bytes.end >= bytes.start, "{unit:?}");
        assert!(
            length.is_none_or(|l| bytes.end <= l),
            "beyond the file: {unit:?}"
        );
        (record, byte) = (records.end, bytes.end);
    }
    assert_eq!(record, file.point_count(), "the records of the units");
}

/// Reads the points `range` within the budget of as many.
fn ask(
    file: &LasFile,
    range: Range<u64>,
    selected: &Selected,
    data: &[u8],
    meter: Meter,
) -> Result<PointCloud, Error> {
    let asked = range.end - range.start;
    let cloud = reading(file, asked).run(meter, "reading points", data.len(), || {
        file.read(range, selected)
    });
    match &cloud {
        Ok(cloud) => assert_eq!(cloud.len() as u64, asked, "the points asked for"),
        Err(e) => check_error(e, data.len(), meter),
    }
    cloud
}

/// Reads the first points of a unit, some deep in a long one, and the first
/// again in one of the other ways a caller can. Each read makes the models of
/// the decoder again, which is most of its time, so an input takes one of
/// those ways, chosen by its bytes, and the inputs of a run all of them.
/// Returns whether every read that asks for what the file has succeeded.
fn read_unit(file: &Arc<LasFile>, unit: &Unit, all: &Selected, data: &[u8], meter: Meter) -> bool {
    let start = unit.records().start;
    let n = unit.len().min(BATCH);
    // Deep in the unit: the records before are decoded and not kept.
    let mut deepest = true;
    if unit.len() > n {
        let deep = (unit.len() - 10).min(DEPTH);
        deepest = ask(file, start + deep..start + deep + 10, all, data, meter).is_ok();
    }
    let Ok(head) = ask(file, start..start + n, all, data, meter) else {
        // A read decodes a unit from its start, and that one ends no sooner.
        assert!(
            unit.len() == n || !deepest,
            "points read deep in a unit, and not its first"
        );
        return false;
    };
    let sum = data.iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
    match sum % 7 {
        // A range within them, and selections. A chunk decoded to its end is
        // checked there: a read that stops before may succeed where the
        // whole does not, never the other way.
        way @ 0..=2 => {
            let schema = file.schema();
            let (names, part) = match way {
                0 => (None, n / 3..2 * n / 3),
                1 => (
                    Some(
                        schema
                            .attributes()
                            .iter()
                            .skip(3)
                            .step_by(2)
                            .map(|a| a.name().to_owned())
                            .chain(schema.flags().step_by(2).map(|f| f.name().to_owned()))
                            .collect(),
                    ),
                    n / 2..n,
                ),
                _ => (Some(Vec::new()), 0..n),
            };
            let selected = select(file, names, data.len(), meter);
            let range = start + part.start..start + part.end;
            let cloud = ask(file, range, &selected, data, meter)
                .unwrap_or_else(|e| panic!("part of what was read: {e}"));
            compare(&head, &cloud, part.start as usize..part.end as usize);
        }
        // In other coordinates (DM-14): the same points, or a value that
        // does not fit.
        3 => {
            let other = Scaling::new(0.5, -1.0).expect("a scale");
            let scaled = OPEN.run(meter, "a selection", data.len(), || {
                file.select_scaled(&Selection::of(Vec::<String>::new()), [other; 3])
            });
            match ask(file, start..start + n, &scaled, data, meter) {
                Ok(_) | Err(Error::Coordinate { .. }) => {}
                Err(e) => panic!("the same points in other coordinates: {e}"),
            }
        }
        // In batches, in one pass (D44): the same points.
        4 => {
            let selected = Arc::new(select(file, None, data.len(), meter));
            let size = n / 3 + 1;
            let mut cursor = UnitCursor::new(Arc::clone(file), unit, selected, size)
                .expect("a cursor over a unit of the file");
            let mut read = 0;
            while read < n as usize {
                let batch =
                    reading(file, size).run(meter, "a batch", data.len(), || cursor.next_batch());
                match batch {
                    Ok(Some(batch)) => {
                        let end = read + batch.points.len();
                        assert!(end > read, "a batch without points");
                        // The last may go on beyond what was read before.
                        if end <= head.len() {
                            compare(&head, &batch.points, read..end);
                        }
                        read = end;
                    }
                    Ok(None) => panic!("{read} points in batches, of {}", unit.len()),
                    Err(e) => {
                        // Only a batch that ends beyond them may fail.
                        let end = unit.len().min(read as u64 + size);
                        assert!(end > n, "part of what was read: {e}");
                        check_error(&e, data.len(), meter);
                        break;
                    }
                }
            }
        }
        way => decode(file, unit, way == 5, all, &head, data, meter),
    }
    deepest
}

/// Decodes a unit read whole, `head`, from its bytes in memory: as it is, or
/// as a caller names a chunk whose count it learned elsewhere, right or not.
fn decode(
    file: &LasFile,
    unit: &Unit,
    same: bool,
    all: &Selected,
    head: &PointCloud,
    data: &[u8],
    meter: Meter,
) {
    let bytes = usize::try_from(unit.bytes().start)
        .ok()
        .zip(usize::try_from(unit.bytes().end).ok())
        .and_then(|(s, e)| data.get(s..e));
    let (Some(bytes), true) = (bytes, unit.len() == head.len() as u64) else {
        return;
    };
    let units = if same {
        vec![unit.clone()]
    } else {
        vec![
            Unit::chunk(unit.records(), unit.bytes()),
            Unit::chunk(0..unit.len() + 1, unit.bytes()),
        ]
    };
    for unit in units {
        let budget = reading(file, unit.len());
        match budget.run(meter, "decoding a unit", data.len(), || {
            file.decode(&unit, bytes, all)
        }) {
            Ok(cloud) if cloud.len() == head.len() => compare(head, &cloud, 0..head.len()),
            Ok(cloud) => assert_eq!(cloud.len() as u64, unit.len()),
            Err(e) => {
                assert!(!same, "a unit that reads does not decode: {e}");
                check_error(&e, data.len(), meter);
            }
        }
    }
}
