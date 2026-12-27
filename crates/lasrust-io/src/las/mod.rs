//! LAS and LAZ files (5.4, 5.5): the header of LAS 1.0 to 1.4, the
//! variable-length and extended records, the extra bytes, and the points of
//! formats 0 to 10 read into columns (IO-22 to IO-24, IO-28 to IO-30, DM-2
//! to DM-4, DM-14).
//!
//! [`LasFile::open`] reads the header and the records of a LAS or LAZ file
//! from any byte source, local, remote or in memory, with one request when
//! they fit in the first 64 KiB; COPC (P1-7), EPT tiles (P1-8) and the
//! catalog (P1-9) read their headers through it. The points are read by
//! ranges of records ([`LasFile::read`]) or by read units ([`Unit`],
//! [`LasFile::units`], [`LasFile::decode`]) into the columns of the
//! attributes of a selection prepared once ([`LasFile::select`],
//! [`LasFile::select_scaled`]), whatever the compression: the records a LAZ
//! chunk decodes to go through the same unpacking as those of an
//! uncompressed file. A [`UnitCursor`] reads one unit in batches, in one pass:
//! a LAZ file without a usable chunk table (D44). A [`FileHeader`] makes the
//! file again without reading its header (D74). The `.lax` index beside a file
//! says which of its records hold the points of a region
//! ([`LasFile::lax_index`], [`LaxIndex`], IO-48).
//!
//! [`LasPlan`] and [`LasWriter`] write point clouds to LAS and LAZ files
//! (IO-23, IO-25 to IO-27, IO-31, DM-15).
//!
//! The behaviour of the reader where a file is defective follows LASlib,
//! LASzip and lasR, whose sources each module names; the differences are
//! proposals of section 12 of the specification.

pub(crate) mod coordinates;
mod cursor;
pub(crate) mod extra_bytes;
mod file;
pub(crate) mod format;
mod header;
mod lax;
mod laz;
mod records;
mod region;
mod stream;
mod unpack;
pub(crate) mod writer;

pub use coordinates::{Conversion, OutOfRange};
pub use cursor::{Decoded, UnitBatch, UnitCursor};
pub use extra_bytes::{MAX_DESCRIPTORS, MAX_ZERO_ATTRIBUTES};
pub use file::{FileHeader, HEADER_READ, LasFile, Selected, Selection};
pub use format::PointFormat;
pub use header::{Las14Fields, LasHeader, PointCounts, ResolvedCount};
pub use lax::{
    CandidateRead, Candidates, LaxBuilder, LaxCells, LaxFault, LaxIndex, LaxPart, LaxPlace,
    MAX_READ, THRESHOLD,
};
pub use laz::Unit;
pub use records::{MAX_EVLR_BYTES, MAX_EVLRS, MAX_VLR_BYTES};
pub use region::Region;
pub use writer::{
    LasContent, LasOptions, LasPlan, LasWriter, Mark, Piece, RUN_POINTS, Run, TimedSource, Written,
};
