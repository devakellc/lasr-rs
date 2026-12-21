//! LAS files (5.4): the header of LAS 1.0 to 1.4, the variable-length and
//! extended records, the extra bytes, and the points of formats 0 to 10 read
//! into columns (IO-22 to IO-24, DM-2 to DM-4).
//!
//! [`LasFile::open`] reads the header and the records of a LAS or LAZ file
//! from any byte source, local, remote or in memory, with one request when
//! they fit in the first 64 KiB; LAZ (P1-3), COPC (P1-7), EPT tiles (P1-8)
//! and the catalog (P1-9) read their headers through it. The points of an
//! uncompressed file are read by ranges of records into the columns of the
//! attributes asked for ([`LasFile::read`]).
//!
//! The behaviour of the reader where a file is defective follows LASlib and
//! lasR, whose sources each module names; the differences are proposals of
//! section 12 of the specification.

mod extra_bytes;
mod file;
mod format;
mod header;
mod records;
mod unpack;

pub use extra_bytes::DESCRIPTOR_SIZE;
pub use file::{HEADER_READ, LasFile, Selection};
pub use format::PointFormat;
pub use header::{
    HEADER_SIZE_12, HEADER_SIZE_13, HEADER_SIZE_14, Las14Fields, LasHeader, PointCounts,
    ResolvedCount,
};
