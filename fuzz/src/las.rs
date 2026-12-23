//! The bodies of the fuzz targets of the LAS reader (QR-8, IO-24): a file
//! opened from arbitrary bytes, through the public interface of `lasr-io`
//! on bytes in memory, and everything a caller can reach from it.
//!
//! The property is that nothing panics, hangs or allocates out of
//! proportion to the input, and that what the reader gives holds together:
//! every message names the file; an uncompressed file that opens from a
//! source of known length reads whole; ranges and selections give the
//! values of the whole read; a selection prepared for another file and a
//! range beyond the records are errors.
//!
//! Each file is opened twice: from a source whose length is known, as a
//! local file or a tile fetched whole, and from one whose length is not, as
//! a remote object served without it (IO-15), where the reader cannot check
//! the point count against the file before the points are read.
//!
//! Each call of the reader, what it prints included, has a budget of memory
//! in proportion to the input (`budget.rs`), which the meter that the caller
//! gives counts. Without one, only the size of the columns read is checked.
//!
//! This file is the body of the targets `las_open` and `las_read` of the
//! fuzz package, and it is compiled into the tests of `lasr-io` on stable as
//! well (`crates/lasr-io/tests/las/hostile.rs`), which run it over a
//! deterministic loop of mutations of the fixtures. It uses nothing but the
//! public interface of `lasr-io` and `lasr-core`, and `budget.rs`.

use std::fmt::Write as _;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use lasr_core::cloud::PointCloud;
use lasr_core::crs::MAX_PARSED_WKT;
use lasr_core::schema::AttributeId;
use lasr_io::las::{LasFile, Selected, Selection};
use lasr_io::{ByteSource, Error, Location, MemorySource, WarningKind};

use super::budget::{Budget, Meter};

/// The name the bytes are read under, which every message must give.
pub const NAME: &str = "fuzz-input.las";

// The budgets of memory, per byte of input, over the most that was measured:
// on the fixtures, on files made to cost the most (`fuzz/seeds.py` keeps the
// worst) and on what libFuzzer made of them (docs/spec.md, appendix C).

/// Of opening a file and of all that is read of it but its CRS and points.
/// The most measured is 7.7: extra-bytes descriptors of one byte whose names
/// and descriptions are not UTF-8.
pub(super) const OPEN: Budget = Budget::new(16);

/// The budget of opening `data`. Opening a LAZ file whose two point counts
/// disagree reads its chunk table and lists its units (IO-24): the models of
/// the table alone take 65 KB, so a LAZ file has the fixed part that listing
/// the units has. The most measured of the smallest files is 69,893 bytes, for
/// one of 2,728, and 67,406 of 568 for the seed `laz_counts_disagree.laz`.
pub(super) fn opening(data: &[u8]) -> Budget {
    // The byte of the point format, whose high bit marks compressed points.
    let compressed = data.get(104).is_some_and(|format| format & 0x80 != 0);
    if compressed {
        OPEN.with_fixed(128 << 10)
    } else {
        OPEN
    }
}

/// Of reading points. The most is 8.5, as MAX_ZERO_ATTRIBUTES bounds it: a
/// record of 20 bytes, read, gives 22 bytes of values and flags and 16
/// attributes of 8 bytes that read as 0.
const READ: Budget = Budget::new(12);

/// Of the CRS. The records are copied, 5.3 times the input at most, for
/// thousands of small ones. The WKT costs the most: up to 62 times its text,
/// of which no more than MAX_PARSED_WKT bytes are parsed (D75; `crs.rs` says
/// what takes them).
const CRS: Budget = Budget::new(8).and_first(64, MAX_PARSED_WKT);

/// Opens `data` as a LAS or LAZ file and walks everything a caller can
/// reach: the header, the schema, the variable-length and extended records,
/// the CRS, the header fields a writer needs, the warnings and their text.
/// Returns whether the file opened from the source whose length is known.
pub fn open(data: &[u8], meter: Meter) -> bool {
    let mut opened = false;
    for (known, source) in sources(data) {
        match opening(data).run(meter, "opening", data.len(), || LasFile::open(source)) {
            Ok(file) => {
                walk(&file, data.len(), meter);
                opened |= known;
            }
            Err(e) => check_error(&e, data.len(), meter),
        }
    }
    opened
}

/// Opens `data` as a LAS file and reads its points: whole, by ranges, with
/// selections of attributes, and with requests that must be refused. Returns
/// whether the points of the file, opened from the source whose length is
/// known, were read. The points of a LAZ file, whose count says nothing of
/// the bytes that hold them, are for the target `laz_read` (`laz.rs`).
pub fn read(data: &[u8], meter: Meter) -> bool {
    let mut read = false;
    for (known, source) in sources(data) {
        match opening(data).run(meter, "opening", data.len(), || LasFile::open(source)) {
            Ok(file) if file.is_compressed() => {}
            Ok(file) => read |= read_points(&file, known, data, meter),
            Err(e) => check_error(&e, data.len(), meter),
        }
    }
    read
}

/// The two sources of `data`: of known length, then of unknown length.
pub(super) fn sources(data: &[u8]) -> [(bool, Arc<dyn ByteSource>); 2] {
    let memory = MemorySource::new(Location::Local(PathBuf::from(NAME)), data.to_vec());
    [
        (true, Arc::new(memory.clone())),
        (false, Arc::new(Unsized(memory))),
    ]
}

/// A source whose length is not known: a remote object served without a
/// length (IO-15).
#[derive(Debug)]
struct Unsized(MemorySource);

impl ByteSource for Unsized {
    fn location(&self) -> &Location {
        self.0.location()
    }
    fn length(&self) -> Option<u64> {
        None
    }
    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.0.read(range)
    }
    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.0.read_all(most)
    }
}

/// Takes what is printed and keeps nothing, so that the memory of printing
/// is that of the product.
pub(super) struct Discard;

impl std::fmt::Write for Discard {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        std::hint::black_box(s);
        Ok(())
    }
}

/// An error names the file (IO-24) and formats without failing.
pub(super) fn check_error(e: &Error, size: usize, meter: Meter) {
    OPEN.run(meter, "the message of an error", size, || {
        let text = e.to_string();
        assert!(
            text.contains(NAME),
            "the error does not name the file: {text}"
        );
        let _ = write!(Discard, "{e:?}");
    });
}

/// Everything a caller can reach from an opened file but its points.
fn walk(file: &LasFile, size: usize, meter: Meter) {
    OPEN.run(meter, "printing the header", size, || {
        let header = file.header();
        let _ = write!(
            Discard,
            "{header:?} {:?} {:?} {:?} {} {} {} {:?}",
            header.version(),
            header.point_format(),
            header.point_counts(),
            header.extra_bytes(),
            header.number_of_evlrs(),
            header.is_compressed(),
            header.las14().map(|f| (
                f.start_of_first_evlr(),
                f.number_of_evlrs(),
                f.point_count(),
                f.points_by_return()
            )),
        );
        let _ = write!(
            Discard,
            "{} {} {} {}",
            file.location(),
            file.point_count(),
            file.record_length(),
            file.is_compressed()
        );
    });
    let schema = file.schema();
    OPEN.run(meter, "printing the schema", size, || {
        let _ = write!(Discard, "{schema:?}");
        for attribute in schema.attributes() {
            assert!(
                schema.find(attribute.name()).is_some(),
                "attribute {} is not found by its name",
                attribute.name()
            );
            let _ = write!(
                Discard,
                "{} {} {:?} {:?}",
                attribute.name(),
                attribute.description(),
                attribute.storage(),
                attribute.descriptor().map(|d| d.len())
            );
        }
    });
    OPEN.run(meter, "printing the records", size, || {
        for record in file.records() {
            let _ = write!(
                Discard,
                "{record:?} {:?} {:?} {}",
                record.user(),
                record.description(),
                record.payload.bytes().map_or(0, <[u8]>::len)
            );
        }
    });
    // A failed listing is tried again by the next call.
    for _ in 0..2 {
        match OPEN.run(meter, "listing the extended records", size, || {
            file.extended_records()
        }) {
            Ok(records) => OPEN.run(meter, "printing the extended records", size, || {
                for record in records {
                    let _ = write!(Discard, "{record:?} {}", record.payload.len());
                }
            }),
            Err(e) => check_error(&e, size, meter),
        }
    }
    let crs = CRS.run(meter, "the CRS", size, || file.crs());
    let unparsed = crs.as_ref().map(|c| c.as_ref()?.unparsed_wkt());
    let unparsed = unparsed.unwrap_or_default();
    match crs {
        Ok(Some(crs)) => OPEN.run(meter, "printing the CRS", size, || {
            let _ = write!(
                Discard,
                "{crs:?} {:?} {:?} {:?}",
                crs.info(),
                crs.source(),
                crs.wkt().map(<[u8]>::len)
            );
        }),
        Ok(None) => {}
        Err(e) => check_error(&e, size, meter),
    }
    match OPEN.run(meter, "the header for a writer", size, || {
        file.cloud_header()
    }) {
        Ok(fields) => OPEN.run(meter, "printing the header for a writer", size, || {
            let _ = write!(Discard, "{fields:?}");
        }),
        Err(e) => check_error(&e, size, meter),
    }
    // Asked for last: the extended records were listed above.
    let warnings = OPEN.run(meter, "the warnings", size, || file.warnings());
    OPEN.run(meter, "printing the warnings", size, || {
        for warning in &warnings {
            let text = warning.to_string();
            assert!(
                text.starts_with(NAME),
                "the warning does not name the file: {text}"
            );
            let _ = write!(Discard, "{} {warning:?}", warning.kind.name());
        }
    });
    // The one of D75 stands for a CRS that was not parsed, and for no other.
    let said = warnings.iter().find_map(|w| match w.kind {
        WarningKind::WktNotParsed { length, .. } => Some(length),
        _ => None,
    });
    assert_eq!(said, unparsed.map(|n| n as u64), "the warning of D75");
    let selected = select(file, None, size, meter);
    assert_eq!(
        selected.schema().attributes().len(),
        schema.attributes().len()
    );
    // By names too, here for the LAZ files, whose points are not read here.
    let names = schema.attributes().iter().step_by(2);
    let names = names.map(|a| a.name().to_owned()).collect();
    select(file, Some(names), size, meter);
}

/// A selection of the attributes and flags of these names, or of all,
/// prepared for `file`.
pub(super) fn select(
    file: &LasFile,
    names: Option<Vec<String>>,
    size: usize,
    meter: Meter,
) -> Selected {
    OPEN.run(meter, "a selection", size, || {
        file.select(&names.map_or_else(Selection::all, Selection::of))
    })
}

/// Reads the points of a file in every way a caller can, and checks that
/// the reads agree. Returns whether the whole read succeeded.
fn read_points(file: &LasFile, known: bool, data: &[u8], meter: Meter) -> bool {
    let read = |range: Range<u64>, selected: &Selected| {
        READ.run(meter, "reading points", data.len(), || {
            file.read(range, selected)
        })
    };
    let n = file.point_count();
    let all = select(file, None, data.len(), meter);
    let whole = match read(0..n, &all) {
        Ok(cloud) => cloud,
        Err(e) => {
            check_error(&e, data.len(), meter);
            // Those of a file whose length is not known may lie beyond its
            // end. A file of known length was checked when it was opened:
            // its records are all there.
            assert!(!known, "a file that opened does not read: {e}");
            return false;
        }
    };
    assert_eq!(whole.len() as u64, n, "the whole read");
    // What the points hold, without a meter: the check that the tests of
    // `lasr-io` make on every platform.
    let columns = whole.columns().iter().map(|c| c.as_bytes().len());
    READ.check(
        "the columns read",
        columns.sum::<usize>() + whole.flags().len(),
        data.len(),
    );
    // `n` is the length of a cloud, so it fits in usize.
    let len = whole.len();

    // By ranges: thirds, then the last point, give the values of the
    // whole read.
    let cuts = [0, len / 3, 2 * len / 3, len];
    let mut pieces = Vec::new();
    for w in cuts.windows(2) {
        let piece = read(w[0] as u64..w[1] as u64, &all)
            .unwrap_or_else(|e| panic!("range {}..{} of a file read whole: {e}", w[0], w[1]));
        assert_eq!(piece.len(), w[1] - w[0]);
        pieces.push(piece);
    }
    for (i, column) in whole.columns().iter().enumerate() {
        let joined: Vec<u8> = pieces
            .iter()
            .flat_map(|p| p.columns()[i].as_bytes().iter().copied())
            .collect();
        assert!(
            joined == column.as_bytes(),
            "the ranges of attribute {} differ from the whole read",
            whole.schema().attributes()[i].name()
        );
    }
    let flags: Vec<u8> = pieces
        .iter()
        .flat_map(|p| p.flags().iter().copied())
        .collect();
    assert_eq!(flags, whole.flags(), "the flags of the ranges");
    if len > 0 {
        let last = read(n - 1..n, &all).expect("the last point");
        assert_eq!(last.x(), &whole.x()[len - 1..]);
    }

    // Selections: none but X, Y and Z; every other attribute and flag over
    // the middle third; names the file does not have.
    let schema = file.schema();
    let some: Vec<String> = schema
        .attributes()
        .iter()
        .skip(3)
        .step_by(2)
        .map(|a| a.name().to_owned())
        .chain(schema.flags().step_by(2).map(|f| f.name().to_owned()))
        .collect();
    let middle = cuts[1]..cuts[2];
    for (names, range) in [
        (Vec::new(), 0..len),
        (some, middle),
        (vec!["no such attribute".to_owned()], 0..len),
    ] {
        let selected = select(file, Some(names), data.len(), meter);
        let part = read(range.start as u64..range.end as u64, &selected)
            .unwrap_or_else(|e| panic!("a selection of a file read whole: {e}"));
        READ.run(meter, "comparing a selection", data.len(), || {
            compare(&whole, &part, range)
        });
    }

    // Requests that must be refused: beyond the records, reversed, or with
    // a selection prepared for another file.
    if let Some(beyond) = n.checked_add(1) {
        assert!(read(0..beyond, &all).is_err(), "a range beyond the records");
    }
    if n > 0 {
        assert!(read(n..0, &all).is_err(), "a reversed range");
    }
    assert_eq!(read(n..n, &all).map(|c| c.len()).ok(), Some(0));
    let [(_, source), _] = sources(data);
    if let Ok(other) = opening(data).run(meter, "opening", data.len(), || LasFile::open(source)) {
        let foreign = select(&other, None, data.len(), meter);
        assert!(read(0..n, &foreign).is_err(), "a selection of another file");
    }
    true
}

/// The columns and flags of `part`, read with a selection over `range`, are
/// those of the same attributes and flags of `whole` over that range.
pub(super) fn compare(whole: &PointCloud, part: &PointCloud, range: Range<usize>) {
    assert_eq!(part.len(), range.len());
    let mut mask = 0;
    for flag in part.schema().flags() {
        mask |= flag.mask();
    }
    for (k, &f) in part.flags().iter().enumerate() {
        assert_eq!(f, whole.flags()[range.start + k] & mask, "flag byte {k}");
    }
    for (attribute, column) in part.schema().attributes().iter().zip(part.columns()) {
        let Some(AttributeId::Column(i)) = whole.schema().find(attribute.name()) else {
            panic!("{} is not in the whole read", attribute.name())
        };
        let full = whole.columns()[i].as_bytes();
        let width = if whole.is_empty() {
            0
        } else {
            full.len() / whole.len()
        };
        assert!(
            column.as_bytes() == &full[range.start * width..range.end * width],
            "the selected column {} differs from the whole read",
            attribute.name()
        );
    }
}
