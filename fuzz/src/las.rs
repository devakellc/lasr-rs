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
//! This file is the body of the targets `las_open` and `las_read` of the
//! fuzz package, and it is compiled into the tests of `lasr-io` on stable as
//! well (`crates/lasr-io/tests/las/hostile.rs`), which run it over a
//! deterministic loop of mutations of the fixtures. It uses nothing but the
//! public interface of `lasr-io` and `lasr-core`.

use std::fmt::Write as _;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use lasr_core::cloud::PointCloud;
use lasr_core::schema::AttributeId;
use lasr_io::las::{LasFile, Selection};
use lasr_io::{ByteSource, Error, Location, MemorySource};

/// The name the bytes are read under, which every message must give.
pub const NAME: &str = "fuzz-input.las";

/// Opens `data` as a LAS or LAZ file and walks everything a caller can
/// reach: the header, the schema, the variable-length and extended records,
/// the CRS, the header fields a writer needs, the warnings and their text.
/// Returns whether the file opened from the source whose length is known.
pub fn open(data: &[u8]) -> bool {
    let mut opened = false;
    for (known, source) in sources(data) {
        match LasFile::open(source) {
            Ok(file) => {
                walk(&file);
                opened |= known;
            }
            Err(e) => check_error(&e),
        }
    }
    opened
}

/// Opens `data` as a LAS or LAZ file and reads its points: whole, by
/// ranges, with selections of attributes, and with requests that must be
/// refused. Returns whether the points of the file, opened from the source
/// whose length is known, were read.
pub fn read(data: &[u8]) -> bool {
    let mut read = false;
    for (known, source) in sources(data) {
        match LasFile::open(source) {
            Ok(file) => read |= read_points(&file, known, data),
            Err(e) => check_error(&e),
        }
    }
    read
}

/// The two sources of `data`: of known length, then of unknown length.
fn sources(data: &[u8]) -> [(bool, Arc<dyn ByteSource>); 2] {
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
    fn read_all(&self) -> Result<Vec<u8>, Error> {
        self.0.read_all()
    }
}

/// An error names the file (IO-24) and formats without failing.
fn check_error(e: &Error) {
    let text = e.to_string();
    assert!(
        text.contains(NAME),
        "the error does not name the file: {text}"
    );
    let _ = format!("{e:?}");
}

/// Everything a caller can reach from an opened file but its points.
fn walk(file: &LasFile) {
    let mut out = String::new();
    let header = file.header();
    let _ = write!(out, "{header:?}");
    let _ = write!(
        out,
        "{:?} {:?} {:?} {} {} {} {:?}",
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
        out,
        "{} {} {} {}",
        file.location(),
        file.point_count(),
        file.record_length(),
        file.is_compressed()
    );
    let schema = file.schema();
    let _ = write!(out, "{schema:?}");
    for attribute in schema.attributes() {
        assert!(
            schema.find(attribute.name()).is_some(),
            "attribute {} is not found by its name",
            attribute.name()
        );
        let _ = write!(
            out,
            "{} {} {:?} {:?}",
            attribute.name(),
            attribute.description(),
            attribute.storage(),
            attribute.descriptor().map(|d| d.len())
        );
    }
    for record in file.records() {
        let _ = write!(
            out,
            "{record:?} {:?} {:?} {}",
            record.user(),
            record.description(),
            record.payload.bytes().map_or(0, <[u8]>::len)
        );
    }
    // A failed listing is tried again by the next call.
    for _ in 0..2 {
        match file.extended_records() {
            Ok(records) => {
                for record in records {
                    let _ = write!(out, "{record:?} {}", record.payload.len());
                }
            }
            Err(e) => check_error(&e),
        }
    }
    match file.crs() {
        Ok(Some(crs)) => {
            let _ = write!(
                out,
                "{crs:?} {:?} {:?} {:?}",
                crs.info(),
                crs.source(),
                crs.wkt().map(<[u8]>::len)
            );
        }
        Ok(None) => {}
        Err(e) => check_error(&e),
    }
    match file.cloud_header() {
        Ok(fields) => {
            let _ = write!(out, "{fields:?}");
        }
        Err(e) => check_error(&e),
    }
    // Asked for last: the extended records were listed above.
    for warning in file.warnings() {
        let text = warning.to_string();
        assert!(
            text.starts_with(NAME),
            "the warning does not name the file: {text}"
        );
        let _ = write!(out, "{text} {} {warning:?}", warning.kind.name());
    }
    let selected = file.select(&Selection::all());
    assert_eq!(
        selected.schema().attributes().len(),
        schema.attributes().len()
    );
    std::hint::black_box(out);
}

/// Reads the points of a file in every way a caller can, and checks that
/// the reads agree. Returns whether the whole read succeeded.
fn read_points(file: &LasFile, known: bool, data: &[u8]) -> bool {
    let n = file.point_count();
    let all = file.select(&Selection::all());
    let whole = match file.read(0..n, &all) {
        Ok(cloud) => cloud,
        Err(e) => {
            check_error(&e);
            // The points of a LAZ file are not read yet (P1-3); those of a
            // file whose length is not known may lie beyond its end. An
            // uncompressed file of known length was checked when it was
            // opened: its records are all there.
            assert!(
                !known || file.is_compressed(),
                "a file that opened does not read: {e}"
            );
            return false;
        }
    };
    assert_eq!(whole.len() as u64, n, "the whole read");
    // `n` is the length of a cloud, so it fits in usize.
    let len = whole.len();

    // By ranges: thirds, then the last point, give the values of the
    // whole read.
    let cuts = [0, len / 3, 2 * len / 3, len];
    let mut pieces = Vec::new();
    for w in cuts.windows(2) {
        let piece = file
            .read(w[0] as u64..w[1] as u64, &all)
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
        let last = file.read(n - 1..n, &all).expect("the last point");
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
        let selected = file.select(&Selection::of(names));
        let part = file
            .read(range.start as u64..range.end as u64, &selected)
            .unwrap_or_else(|e| panic!("a selection of a file read whole: {e}"));
        compare(&whole, &part, range);
    }

    // Requests that must be refused: beyond the records, reversed, or with
    // a selection prepared for another file.
    if let Some(beyond) = n.checked_add(1) {
        assert!(
            file.read(0..beyond, &all).is_err(),
            "a range beyond the records"
        );
    }
    if n > 0 {
        assert!(file.read(n..0, &all).is_err(), "a reversed range");
    }
    assert_eq!(file.read(n..n, &all).map(|c| c.len()).ok(), Some(0));
    if let Ok(other) = LasFile::open(Arc::new(MemorySource::new(
        Location::Local(PathBuf::from(NAME)),
        data.to_vec(),
    ))) {
        let foreign = other.select(&Selection::all());
        assert!(
            file.read(0..n, &foreign).is_err(),
            "a selection of another file"
        );
    }
    true
}

/// The columns and flags of `part`, read with a selection over `range`, are
/// those of the same attributes and flags of `whole` over that range.
fn compare(whole: &PointCloud, part: &PointCloud, range: Range<usize>) {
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
