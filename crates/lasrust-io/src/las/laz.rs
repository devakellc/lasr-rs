//! LAZ (5.5): the LASzip record, the chunk table, the read units of a file
//! and the decoding of a unit from its own bytes (IO-28 to IO-30).
//!
//! Points are decoded with the record decompressors of the `laz` crate
//! (Apache-2.0), chosen by the version of the LAZ items as `laz` chooses
//! them (versions 1 and 2 point-wise, 3 and 4 layered) among those it decodes
//! as LASzip does ([`is_decoded`]), never with its
//! parallel functions: a unit is decoded from its own bytes, on the thread
//! of the caller (IO-29). The decoded records are those of an uncompressed
//! file, which the unpacking of the LAS reader turns into columns.
//!
//! What is checked, and why, follows LASzip as vendored in lasR at
//! `c16f7aa9` (Apache-2.0): the items against the point record length and
//! against each other (`LASzip::check` in `laszip.cpp`), and the chunk
//! table (`LASreadPoint::read_chunk_table` in `lasreadpoint.cpp`): its offset
//! of −1 that sends the reader to the last 8 bytes of the file, an offset
//! that points at the start of the point data when the compressor was
//! interrupted, version 0, and chunks whose starts increase. LASzip reads a
//! file of fixed-size chunks whose table is missing or corrupt one chunk
//! after the other, with a warning, and fails on one of variable-size
//! chunks; so does this reader. The table itself is decoded as `laz`'s
//! `ChunkTable::read` decodes it, with its arithmetic decoder and integer
//! decompressor, so that the number of chunks it counts is checked against
//! the bytes of the point data before any entry is kept.
//!
//! Beyond LASzip, every chunk must hold its first point raw (at least one
//! record of bytes), a chunk of variable size at least one point, and the
//! chunks must end before the table starts; a layered chunk stores its point
//! count, which is compared with the count the reader derived (IO-29); and a
//! chunk decoded whole must end where the table says it ends, which LASzip
//! checks when it reaches the next chunk.

use std::io::{Cursor, Read, Seek};
use std::ops::Range;

use ::laz::DecompressionSelection;
use ::laz::record::{
    LayeredPointRecordDecompressor, RecordDecompressor, SequentialPointRecordDecompressor,
};
use ::laz::{LazItem, LazItemType, LazVlr};

use super::format::{Decode, PointFormat};

/// The user ID of the LASzip record.
pub(crate) const LASZIP_USER: &str = "laszip encoded";
/// The record ID of the LASzip record.
pub(crate) const LASZIP_RECORD: u16 = 22204;

/// How many bytes of records are decoded at once, at least one record: the
/// records of a unit grow by this much at a time, as the bytes of the unit
/// yield them, never by the count a field gives nor by that count times the
/// length of a record, which a field gives too (EN-42).
pub(super) const BLOCK: usize = 1 << 20;

/// The most points a unit may count per byte of its compressed points (D43).
/// LASzip's models encode fewer than about 2,000 identical points a byte,
/// and the densest files laszip wrote in the tests of this reader held 665.
/// It refuses counts that no compressed bytes can hold; it does not bound
/// memory, which [`BLOCK`] and the range of a read do.
const POINTS_PER_BYTE: u64 = 4096;

/// The most chunks of a chunk table: 500 billion points in the chunks of
/// 50,000 that LASzip makes. The table counts them and a few bytes can stand
/// for any number of equal ones, which take 16 bytes each once decoded, while
/// the bytes of the chunks, against which the count is checked, may be a claim
/// of a server or a hole in a sparse file (IO-33).
const MAX_CHUNKS: u32 = 10_000_000;
/// The most chunks whose entries are kept of a table that was read only to
/// decide between two point counts (IO-24): 1 MiB of them. Those of a longer
/// one are decoded again when its points are read.
const KEPT_CHUNKS: usize = 1 << 16;
/// The most bytes that are read of a table for that decision: some 300,000
/// chunks, 15 billion points in those of LASzip.
pub(crate) const DECISION_BYTES: u64 = 1 << 20;
/// The most bytes of a chunk table: 6 for each of so many chunks
/// (IO-33).
pub(crate) const MAX_TABLE_BYTES: u64 = 64 << 20;

/// The most extra bytes a point of a LAZ file may carry, whether descriptors
/// describe them or not: the size of its BYTE or BYTE14 item (D48). A
/// decompressor of `laz` builds its models for each of them when it is made,
/// selected or not: about 2.4 KB an extra byte, four times that for a
/// layered chunk that meets four scanner channels, for every chunk that a
/// thread decodes. LASzip reads any number (V77).
pub(crate) const MAX_EXTRA_BYTES: u16 = 4096;

/// How the points of a LAZ file are cut into chunks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chunking {
    /// Chunks of this many points, the last one fewer (compressors 2 and 3).
    Fixed(u32),
    /// Chunks of their own counts, which the chunk table gives (a chunk size
    /// of 0 or 2^32 − 1, as COPC writes).
    Variable,
    /// One stream without chunks and without chunk table (compressor 1).
    None,
}

/// The LASzip record of a LAZ file, checked against its header.
#[derive(Clone, Debug)]
pub(crate) struct Laz {
    items: Vec<LazItem>,
    /// Whether the items are of versions 3 and 4, decoded in layers.
    layered: bool,
    chunking: Chunking,
    /// The bytes of a record, the sum of the sizes of the items.
    record_size: usize,
}

/// Why a LASzip record cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RecordFault {
    /// Malformed, or in contradiction with the header.
    Invalid(String),
    /// A compressor or an item version that `laz` does not decode.
    Unsupported(String),
}

/// The name LASzip gives an item type.
fn item_name(t: LazItemType) -> &'static str {
    match t {
        LazItemType::Byte(_) => "BYTE",
        LazItemType::Point10 => "POINT10",
        LazItemType::GpsTime => "GPSTIME11",
        LazItemType::RGB12 => "RGB12",
        LazItemType::WavePacket13 => "WAVEPACKET13",
        LazItemType::Point14 => "POINT14",
        LazItemType::RGB14 => "RGB14",
        LazItemType::RGBNIR14 => "RGBNIR14",
        LazItemType::WavePacket14 => "WAVEPACKET14",
        LazItemType::Byte14(_) => "BYTE14",
    }
}

/// The items of a list, as `POINT10 2, GPSTIME11 2`.
fn items_text(items: &[LazItem]) -> String {
    items
        .iter()
        .map(|i| {
            format!(
                "{} {} of {} bytes",
                item_name(i.item_type()),
                i.version(),
                i.size()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The item types that LASzip writes for a point format with `extra` extra
/// bytes per record, in its order (`LASzip::setup` in `laszip.cpp`).
fn expected_items(format: PointFormat, extra: u16) -> Vec<LazItemType> {
    use LazItemType::*;
    let mut items = match format.id() {
        0 => vec![Point10],
        1 => vec![Point10, GpsTime],
        2 => vec![Point10, RGB12],
        3 => vec![Point10, GpsTime, RGB12],
        4 => vec![Point10, GpsTime, WavePacket13],
        5 => vec![Point10, GpsTime, RGB12, WavePacket13],
        6 => vec![Point14],
        7 => vec![Point14, RGB14],
        8 => vec![Point14, RGBNIR14],
        9 => vec![Point14, WavePacket14],
        _ => vec![Point14, RGBNIR14, WavePacket14],
    };
    if extra > 0 {
        items.push(if format.is_extended() {
            Byte14(extra)
        } else {
            Byte(extra)
        });
    }
    items
}

/// Whether an item of this type and version is read: the pairs that both
/// LASzip (`LASreadPoint::setup` in `lasreadpoint.cpp`) and `laz` have the
/// decoder of, each checked on a file that LASzip's own encoder wrote
/// (`tests/golden/laz/made`, `laszip-items` for those laszip does not
/// write), and WAVEPACKET13 2, which is LASzip's version 1 under another
/// label: the encoder of `laz` writes it so, and LASzip, which has no version
/// 2 of it, refuses the file, as lasR does (D47, V76; checked on files of
/// that encoder, `tests/data/laz-crate`).
///
/// `laz` 0.14.0 also takes BYTE 1, which it decodes as BYTE 2, another code
/// (LASzip's version 1 has an integer compressor of 8 bits where version 2
/// has a model of 256 symbols): the values of every item are then wrong
/// (D41, V74).
///
/// LASzip takes a version 2 of the items of formats 6 to 10, of a prototype,
/// which it decodes as version 3 and has no encoder for; `laz` does not
/// (D47, V75).
fn is_decoded(item: &LazItem) -> bool {
    use LazItemType::*;
    match item.item_type() {
        Point10 | GpsTime | RGB12 | WavePacket13 => matches!(item.version(), 1 | 2),
        Byte(_) => item.version() == 2,
        Point14 | RGB14 | RGBNIR14 | WavePacket14 | Byte14(_) => matches!(item.version(), 3 | 4),
    }
}

/// The records a read decodes, from one unit or several.
#[derive(Debug, Default)]
pub(crate) struct Records {
    /// Those asked for, one after the other.
    pub(crate) kept: Vec<u8>,
    /// The bytes the read asks for, at most.
    most: usize,
    /// The last block of records decoded and not kept.
    skipped: Vec<u8>,
}

impl Records {
    /// For a read that asks for `most` bytes of records. Nothing is
    /// allocated: `most` may come from a count of the file.
    pub(crate) fn new(most: usize) -> Self {
        Self {
            most,
            ..Self::default()
        }
    }

    /// Forgets the records and keeps their memory, for a read that asks for
    /// `most` bytes.
    pub(super) fn clear(&mut self, most: usize) {
        self.kept.clear();
        self.most = most;
    }

    /// Room for `bytes` of records: of those asked for, at the end of the ones
    /// kept, or of others, each block over the last.
    pub(super) fn room(&mut self, bytes: usize, skipped: bool) -> &mut [u8] {
        if skipped {
            self.skipped.resize(bytes, 0);
            &mut self.skipped[..]
        } else {
            self.grow(bytes)
        }
    }

    /// `bytes` more bytes at the end of the records kept. The buffer at most
    /// doubles, so that it follows what was decoded, and does not grow
    /// beyond what the read asks for.
    fn grow(&mut self, bytes: usize) -> &mut [u8] {
        let at = self.kept.len();
        if self.kept.capacity() - at < bytes {
            let left = self.most.saturating_sub(at);
            self.kept.reserve_exact(at.min(left).max(bytes));
        }
        self.kept.resize(at + bytes, 0);
        &mut self.kept[at..]
    }
}

impl Laz {
    /// Reads the payload of the LASzip record of a file of point format
    /// `format` whose records are `record_length` bytes long, and checks it:
    /// a compressor that `laz` decodes, the arithmetic coder, the items that
    /// LASzip writes for that format and length, of versions that one record
    /// decompressor of `laz` decodes.
    pub(crate) fn from_record(
        payload: &[u8],
        format: PointFormat,
        record_length: u16,
    ) -> Result<Self, RecordFault> {
        let invalid = |reason: String| RecordFault::Invalid(format!("its LASzip record {reason}"));
        if payload.len() < 34 {
            return Err(invalid(format!(
                "is {} bytes long, less than the 34 bytes of its fixed fields",
                payload.len()
            )));
        }
        let u16_at = |at: usize| u16::from_le_bytes([payload[at], payload[at + 1]]);
        let compressor = u16_at(0);
        let coder = u16_at(2);
        let chunk_size = u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]]);
        if coder != 0 {
            return Err(invalid(format!(
                "names the coder {coder}, and LASzip has only the arithmetic coder, 0"
            )));
        }
        let chunking = match compressor {
            1 => Chunking::None,
            2 | 3 if chunk_size == 0 || chunk_size == u32::MAX => Chunking::Variable,
            2 | 3 => Chunking::Fixed(chunk_size),
            0 => {
                return Err(RecordFault::Unsupported(
                    "its LASzip record names the compressor 0, points stored without \
                     compression, which LAZ files do not use"
                        .into(),
                ));
            }
            other => {
                return Err(RecordFault::Unsupported(format!(
                    "its LASzip record names the compressor {other}; LASzip knows 1 to 3"
                )));
            }
        };
        // laz makes room for the items that the record counts before it reads
        // them: 512 KB for a record that lies.
        let listed = usize::from(u16_at(32));
        if payload.len() < 34 + 6 * listed {
            return Err(invalid(format!(
                "cannot be read: it lists {listed} items of 6 bytes, and is {} bytes long",
                payload.len()
            )));
        }
        let vlr =
            LazVlr::from_buffer(payload).map_err(|e| invalid(format!("cannot be read: {e}")))?;
        let items = vlr.items().clone();
        let extra = record_length.saturating_sub(format.size());
        let expected = expected_items(format, extra);
        let types: Vec<LazItemType> = items.iter().map(|i| i.item_type()).collect();
        if record_length < format.size() || types != expected {
            let wanted: Vec<String> = expected
                .iter()
                .map(|&t| match t {
                    LazItemType::Byte(n) | LazItemType::Byte14(n) => {
                        format!("{} of {n} bytes", item_name(t))
                    }
                    t => item_name(t).to_owned(),
                })
                .collect();
            return Err(invalid(format!(
                "lists the items {} for point format {} with records of {record_length} bytes, \
                 which LASzip writes as {}",
                items_text(&items),
                format.id(),
                wanted.join(", ")
            )));
        }
        if extra > MAX_EXTRA_BYTES {
            return Err(RecordFault::Unsupported(format!(
                "its points carry {extra} extra bytes each, and at most {MAX_EXTRA_BYTES} are \
                 read from compressed points, whose decoder needs memory for each of them"
            )));
        }
        if items
            .iter()
            .any(|i| matches!(i.item_type(), LazItemType::Byte(_)) && i.version() == 1)
        {
            return Err(RecordFault::Unsupported(format!(
                "its points were compressed with version 1 of LASzip's items ({}), whose extra \
                 bytes cannot be read: the decoder has only version 2 of them and would give \
                 wrong values for every attribute; laszip decompresses the file, which can then \
                 be compressed again",
                items_text(&items)
            )));
        }
        if !items.iter().all(is_decoded) {
            return Err(RecordFault::Unsupported(format!(
                "its LASzip record lists the items {}: versions 1 and 2 of the items of point \
                 formats 0 to 5 are read, only 2 of BYTE, and versions 3 and 4 of those of \
                 formats 6 to 10",
                items_text(&items)
            )));
        }
        // The items are those of the format, all point-wise or all layered.
        let layered = format.is_extended();
        if layered != (compressor == 3) {
            return Err(invalid(format!(
                "names the compressor {compressor} for the items {}, which the compressor {} \
                 writes",
                items_text(&items),
                if layered { 3 } else { 2 }
            )));
        }
        Ok(Self {
            items,
            layered,
            chunking,
            record_size: usize::from(record_length),
        })
    }

    /// How the points are cut into chunks.
    pub(crate) fn chunking(&self) -> Chunking {
        self.chunking
    }

    /// The bytes of a decoded record.
    pub(crate) fn record_size(&self) -> usize {
        self.record_size
    }

    /// Whether the points of a chunk are in layers, which are read whole with
    /// its first point.
    pub(super) fn is_layered(&self) -> bool {
        self.layered
    }

    /// The bytes at the start of a layered chunk that tell its length: its
    /// first point, its count and the lengths of its layers
    /// ([`layered_length`](Self::layered_length)).
    pub(super) fn layered_head(&self) -> usize {
        let layers: usize = (self.items.iter())
            .map(|item| match item.item_type() {
                LazItemType::Point14 => 9,
                LazItemType::RGBNIR14 => 2,
                LazItemType::Byte14(n) => usize::from(n),
                _ => 1,
            })
            .sum();
        self.record_size + 4 + 4 * layers
    }

    /// The length of a layered chunk that starts with `head`, of
    /// [`layered_head`](Self::layered_head) bytes. It is a claim.
    pub(super) fn layered_length(&self, head: &[u8]) -> u64 {
        let (sizes, _) = head[self.record_size + 4..].as_chunks::<4>();
        let layers = sizes.iter().map(|&b| u64::from(u32::from_le_bytes(b)));
        head.len() as u64 + layers.sum::<u64>()
    }

    /// A decompressor of the items of the file over `input`, which gives the
    /// bytes of a chunk from its start.
    pub(super) fn decompressor<'a, R: Read + Seek + Send + 'a>(
        &self,
        input: R,
        selection: DecompressionSelection,
    ) -> Result<Decompressor<'a, R>, String> {
        let mut d: Decompressor<'a, R> = if self.layered {
            Box::new(LayeredPointRecordDecompressor::new(input))
        } else {
            Box::new(SequentialPointRecordDecompressor::new(input))
        };
        // The items were checked against those of the record decompressor
        // when the record was read.
        d.set_fields_from(&self.items).map_err(|e| e.to_string())?;
        if d.record_size() != self.record_size {
            return Err(format!(
                "laz decodes records of {} bytes for items of {}",
                d.record_size(),
                self.record_size
            ));
        }
        d.set_selection(selection);
        Ok(d)
    }

    /// The count that a layered chunk stores after its first point, `bytes`
    /// being the start of the chunk (laz reads it and drops it,
    /// `LayeredPointRecordDecompressor`), checked against what is `held`.
    pub(super) fn stored_count(&self, bytes: &[u8], held: Held) -> Result<u64, Fault> {
        let size = self.record_size;
        let Some(count) = bytes.get(size..size + 4) else {
            return Err(Fault::at(
                bytes.len(),
                format!(
                    "the chunk ends within its first point and its count: it is {} bytes long",
                    bytes.len()
                ),
            ));
        };
        let stored = u64::from(u32::from_le_bytes([count[0], count[1], count[2], count[3]]));
        let mismatch = match held {
            Held::Exactly(n) => (stored != n).then(|| format!("the chunk table gives {n}")),
            Held::AtMost(n) => (stored > n).then(|| format!("the chunk size is {n}")),
        };
        match mismatch {
            Some(what) => Err(Fault::at(
                size,
                format!("the chunk stores the count {stored}, and {what}"),
            )),
            None => Ok(stored),
        }
    }

    /// That a chunk of `length` bytes holds its first point. A decompressor of
    /// laz allocates models for each byte of its items, about 2.4 KB per extra
    /// byte of a record, and for a layered record as much again for each other
    /// scanner channel it meets: it is made only for a chunk that holds one
    /// record at least, so that what it allocates follows the bytes of the
    /// file.
    pub(super) fn check_first(&self, length: usize) -> Result<(), Fault> {
        let size = self.record_size;
        if length >= size {
            return Ok(());
        }
        Err(Fault::at(
            length,
            format!("the chunk is {length} bytes long, less than its first point of {size} bytes"),
        ))
    }

    /// Decodes the first `take` points of one chunk that starts at
    /// `bytes[0]`, appending to those of `out` the records of the points
    /// `wanted`: ranges numbered from 0 in the chunk, sorted, disjoint and
    /// within the first `take`. A chunk decodes only from its first point:
    /// the other records are decoded one block over the other, and not kept.
    /// `held` says how many points the chunk holds. Returns the bytes the
    /// chunk took, when they are known: for a layered chunk once its first
    /// point is decoded, for a point-wise chunk when all its points were.
    fn decode_chunk(
        &self,
        bytes: &[u8],
        held: Held,
        take: u64,
        wanted: &[Range<u64>],
        selection: DecompressionSelection,
        out: &mut Records,
    ) -> Result<Option<usize>, Fault> {
        let size = self.record_size;
        if take > 0 {
            self.check_first(bytes.len())?;
        }
        if self.layered {
            let stored = self.stored_count(bytes, held)?;
            if take > stored {
                return Err(too_few(size, stored, take));
            }
        }
        if take == 0 {
            return Ok(None);
        }
        let mut d =
            (self.decompressor(Cursor::new(bytes), selection)).map_err(|e| Fault::at(0, e))?;
        let mut done = 0;
        let mut consumed = None;
        let mut ranges = wanted.iter();
        let mut range = ranges.next();
        while done < take {
            // The range that holds the next point, or the one after it.
            while range.is_some_and(|r| r.end <= done) {
                range = ranges.next();
            }
            let (skipped, until) = match range {
                Some(r) if done < r.start => (true, r.start),
                Some(r) => (false, r.end),
                None => (true, take),
            };
            let n = (until - done).min((BLOCK / size).max(1) as u64) as usize;
            let block = out.room(n * size, skipped);
            for record in block.chunks_exact_mut(size) {
                if let Err(e) = d.decompress_next(record) {
                    let position = d.get().position() as usize;
                    return Err(undecodable(position.min(bytes.len()), done + 1, &e));
                }
                done += 1;
            }
            if self.layered && consumed.is_none() {
                // Its layers are read with its first point.
                consumed = Some(d.get().position() as usize);
            }
        }
        if !self.layered && held == Held::Exactly(take) {
            consumed = Some(d.get().position() as usize);
        }
        Ok(consumed)
    }

    /// Decodes the points `wanted` of a unit of one chunk from `bytes`, its
    /// bytes: ranges numbered from 0 in the unit, sorted and disjoint, whose
    /// records are appended to those of `out`. The points before and between
    /// them are decoded and not kept: what a read holds follows the points
    /// asked for, not where they are in the unit. Each point is decoded once,
    /// and none after the last asked for. After an error `out` holds a part of
    /// them. A sequential unit is decoded by a [`Stream`](super::stream::Stream).
    pub(crate) fn decode_unit(
        &self,
        unit: &Unit,
        bytes: &[u8],
        wanted: &[Range<u64>],
        selection: DecompressionSelection,
        out: &mut Records,
    ) -> Result<(), Fault> {
        let Coding::Chunk(held) = unit.coding else {
            return Err(Fault::at(0, "the unit is not one chunk".into()));
        };
        let take = wanted.last().map_or(0, |r| r.end);
        match self.decode_chunk(bytes, held, take, wanted, selection, out)? {
            Some(end) if end != bytes.len() => Err(misplaced_end(end, bytes.len())),
            _ => Ok(()),
        }
    }
}

/// A decompressor of the records of a chunk, over what gives its bytes.
pub(super) type Decompressor<'a, R> = Box<dyn RecordDecompressor<R> + Send + 'a>;

/// The fault of a layered chunk of which more points are counted than it
/// stores; `at` is where its count is.
pub(super) fn too_few(at: usize, stored: u64, counted: u64) -> Fault {
    Fault::at(
        at,
        format!("the chunk stores {stored} points, and {counted} are counted in it"),
    )
}

/// The fault of the point `number` of a chunk, from 1.
pub(super) fn undecodable(at: usize, number: u64, error: &std::io::Error) -> Fault {
    Fault::at(
        at,
        format!("cannot decode point {number} of the chunk: {error}"),
    )
}

/// The fault of a chunk of `length` bytes whose points end at another byte.
pub(super) fn misplaced_end(end: usize, length: usize) -> Fault {
    Fault::at(
        end.min(length),
        format!("the chunk is corrupt: its points end at byte {end} of its {length} bytes"),
    )
}

/// A fault found while decoding a unit: the byte of the unit where it was
/// found, and what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fault {
    pub(crate) at: usize,
    pub(crate) reason: String,
}

impl Fault {
    pub(super) fn at(at: usize, reason: String) -> Self {
        Self { at, reason }
    }
}

/// How many points a chunk holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Held {
    /// Exactly this many: a chunk of variable size, a COPC node, or a chunk
    /// of fixed size that is not the last.
    Exactly(u64),
    /// At most this many: the last chunk of fixed-size chunks, whose count
    /// the chunk table does not give.
    AtMost(u64),
}

/// How the points of a unit are coded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Coding {
    /// One chunk.
    Chunk(Held),
    /// Chunks of this many points one after the other (`u64::MAX` for a
    /// stream without chunks): a file whose chunk table is not usable, or
    /// that was compressed without chunks.
    Sequential(u64),
}

/// A read unit of a file (IO-29): records decoded on their own from bytes of
/// the file. A LAZ file's units are the chunks of its chunk table, or the
/// whole file when it is read as one sequential unit; any range of records
/// of an uncompressed file is a unit.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Unit {
    records: Range<u64>,
    bytes: Range<u64>,
    coding: Coding,
}

impl Unit {
    /// One LAZ chunk at `bytes` of a file, which holds exactly the records
    /// `records`: a COPC node (IO-34) or a chunk whose bytes and count the
    /// caller learned elsewhere. For an uncompressed file, the bytes of the
    /// records `records`.
    pub fn chunk(records: Range<u64>, bytes: Range<u64>) -> Self {
        let held = records.end.saturating_sub(records.start);
        Self {
            records,
            bytes,
            coding: Coding::Chunk(Held::Exactly(held)),
        }
    }

    /// The records it gives, numbered from 0 in file order. They are read,
    /// not changed: a unit decodes from its first record, so one whose
    /// records were moved would give others than it names.
    pub fn records(&self) -> Range<u64> {
        self.records.clone()
    }

    /// Its bytes in the file.
    pub fn bytes(&self) -> Range<u64> {
        self.bytes.clone()
    }

    /// Why its count cannot be true, when it counts more points than its
    /// compressed bytes can hold ([`POINTS_PER_BYTE`], D43).
    pub(crate) fn too_dense(&self) -> Option<String> {
        let bytes = self.bytes.end.saturating_sub(self.bytes.start);
        (self.len() > bytes.saturating_mul(POINTS_PER_BYTE)).then(|| {
            format!(
                "{} points are counted in {bytes} bytes of compressed points, more than \
                 {POINTS_PER_BYTE} a byte, which LASzip cannot encode",
                self.len()
            )
        })
    }

    /// How its points are coded.
    pub(super) fn coding(&self) -> Coding {
        self.coding
    }

    /// The number of records it gives.
    pub fn len(&self) -> u64 {
        self.records.end.saturating_sub(self.records.start)
    }

    /// Whether it gives no record.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether it is a whole file read one chunk after the other, because
    /// its chunk table cannot be used or it was compressed without chunks.
    pub fn is_sequential(&self) -> bool {
        matches!(self.coding, Coding::Sequential(_))
    }

    /// The points of a compressed chunk of a unit that is
    /// [sequential](Self::is_sequential), as its LASzip record gives them; as
    /// many as there are of a file that was compressed without chunks.
    pub fn points_per_chunk(&self) -> Option<u64> {
        match self.coding {
            Coding::Sequential(points) => Some(points),
            Coding::Chunk(_) => None,
        }
    }
}

/// One entry of a chunk table: the bytes of a chunk and, for chunks of
/// variable size, its points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) points: u64,
    pub(crate) bytes: u64,
}

/// The chunks of a table, and the points of those of variable size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sums {
    chunks: u64,
    points: u64,
}

impl Sums {
    fn add(&mut self, entry: &Entry) {
        self.chunks += 1;
        // At most MAX_CHUNKS counts of 32 bits.
        self.points += entry.points;
    }

    /// Whether the table allows a point count (IO-24): with n chunks of a
    /// fixed size s, a count above (n − 1) × s and at most n × s; with
    /// chunks of variable size, the sum of their counts.
    pub(crate) fn allows(&self, chunking: Chunking, count: u64) -> bool {
        let n = self.chunks;
        match chunking {
            Chunking::Fixed(s) => {
                let s = u64::from(s);
                if n == 0 {
                    count == 0
                } else {
                    count > (n - 1) * s && count <= n * s
                }
            }
            Chunking::Variable => self.points == count,
            Chunking::None => false,
        }
    }
}

/// Why a chunk table could not be decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TableFault {
    /// The bytes end before the table does: more are needed, if the file
    /// holds them.
    Short,
    /// The table cannot be used, and why.
    Unusable(String),
}

/// Decodes a chunk table from `bytes`, which start where the table does:
/// its version, 0, the number of chunks, then the entries, arithmetic coded,
/// the points of each chunk first when the chunks are of variable size
/// (`laz`'s `ChunkTable::read`, LASzip's `read_chunk_table`). Every chunk
/// must hold at least `min_bytes` and a chunk of variable size at least one
/// point, and the chunks together at most `region` bytes, the bytes between
/// the start of the chunks and the table: the number of chunks the table
/// counts is checked against those bytes before any entry is decoded, so
/// that what is kept is bounded by what the file holds.
pub(crate) fn decode_table(
    bytes: &[u8],
    variable: bool,
    min_bytes: u64,
    region: u64,
) -> Result<Vec<Entry>, TableFault> {
    let mut entries = Vec::new();
    walk_table(bytes, variable, min_bytes, region, &mut |entry| {
        entries.push(entry)
    })?;
    Ok(entries)
}

/// What a chunk table counts, and its entries when there are at most
/// [`KEPT_CHUNKS`]: as [`decode_table`] decodes them, without holding the 16
/// bytes of each of any number.
pub(crate) fn count_table(
    bytes: &[u8],
    variable: bool,
    min_bytes: u64,
    region: u64,
) -> Result<(Sums, Option<Vec<Entry>>), TableFault> {
    let mut sums = Sums::default();
    let mut entries = Some(Vec::new());
    walk_table(bytes, variable, min_bytes, region, &mut |entry| {
        sums.add(&entry);
        match &mut entries {
            Some(kept) if kept.len() < KEPT_CHUNKS => kept.push(entry),
            _ => entries = None,
        }
    })?;
    Ok((sums, entries))
}

/// The number of chunks that a table counts, checked as [`decode_table`] says.
pub(crate) fn counted_chunks(bytes: &[u8], min_bytes: u64, region: u64) -> Result<u32, TableFault> {
    let Some(head) = bytes.get(..8) else {
        return Err(TableFault::Short);
    };
    let version = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
    let n = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    if version != 0 {
        return Err(TableFault::Unusable(format!(
            "its version is {version}, where LASzip writes 0"
        )));
    }
    let most = region / min_bytes.max(1);
    if u64::from(n) > most {
        return Err(TableFault::Unusable(format!(
            "it counts {n} chunks, and the {region} bytes of compressed points hold at most \
             {most} chunks of at least {min_bytes} bytes"
        )));
    }
    if n > MAX_CHUNKS {
        return Err(TableFault::Unusable(format!(
            "it counts {n} chunks, more than the {MAX_CHUNKS} that are read"
        )));
    }
    Ok(n)
}

/// The bytes that the list of the units of `chunks` chunks takes while it is
/// made: an entry of the table for each, in a list that grows, and a unit.
pub(crate) fn listed_bytes(chunks: u32) -> u64 {
    u64::from(chunks) * (2 * size_of::<Entry>() + size_of::<Unit>()) as u64
}

/// Gives each entry of a chunk table to `each`, in order.
fn walk_table(
    bytes: &[u8],
    variable: bool,
    min_bytes: u64,
    region: u64,
    each: &mut dyn FnMut(Entry),
) -> Result<(), TableFault> {
    use ::laz::decoders::ArithmeticDecoder;
    use ::laz::decompressors::IntegerDecompressorBuilder;
    let n = counted_chunks(bytes, min_bytes, region)?;
    if n == 0 {
        return Ok(());
    }
    let short = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            TableFault::Short
        } else {
            TableFault::Unusable(format!("its entries cannot be decoded: {e}"))
        }
    };
    let mut decoder = ArithmeticDecoder::new(&bytes[8..]);
    decoder.read_init_bytes().map_err(short)?;
    let mut ic = IntegerDecompressorBuilder::new()
        .bits(32)
        .contexts(2)
        .build_initialized();
    let mut previous = Entry {
        points: 0,
        bytes: 0,
    };
    let mut total = 0u64;
    for i in 0..n {
        let points = if variable {
            // As laz and LASzip: the previous value as a 32-bit integer.
            let p = ic
                .decompress(&mut decoder, previous.points as i32, 0)
                .map_err(short)?;
            u64::from(p as u32)
        } else {
            0
        };
        let b = ic
            .decompress(&mut decoder, previous.bytes as i32, 1)
            .map_err(short)?;
        let b = u64::from(b as u32);
        if variable && points == 0 {
            return Err(TableFault::Unusable(format!(
                "its chunk {i} holds no point"
            )));
        }
        if b < min_bytes {
            return Err(TableFault::Unusable(format!(
                "its chunk {i} is {b} bytes long, less than the {min_bytes} bytes of its first \
                 point"
            )));
        }
        total += b;
        if total > region {
            return Err(TableFault::Unusable(format!(
                "its chunks take {total} bytes by chunk {i}, more than the {region} bytes \
                 between the start of the chunks and the table"
            )));
        }
        let entry = Entry { points, bytes: b };
        each(entry);
        previous = entry;
    }
    Ok(())
}

/// The chunk table of a file and where it lies.
#[derive(Clone, Debug)]
pub(crate) struct Table {
    /// The offset of the first chunk.
    pub(crate) start: u64,
    pub(crate) entries: Vec<Entry>,
}

impl Table {
    /// What the table counts.
    pub(crate) fn sums(&self) -> Sums {
        let mut sums = Sums::default();
        self.entries.iter().for_each(|entry| sums.add(entry));
        sums
    }

    /// The units of `count` points: the chunks that hold them, in file
    /// order, the last cut at the count, and [`Beyond`] when the chunks hold
    /// more points than the count; an error when they hold fewer.
    pub(crate) fn units(
        &self,
        chunking: Chunking,
        count: u64,
    ) -> Result<(Vec<Unit>, Option<Beyond>), String> {
        let n = self.entries.len() as u64;
        let (capacity, at_least) = match chunking {
            Chunking::Fixed(s) => {
                let s = u64::from(s);
                (n * s, n.saturating_sub(1) * s + u64::from(n > 0))
            }
            _ => {
                let sum = self.entries.iter().map(|e| e.points).sum::<u64>();
                (sum, sum)
            }
        };
        if count > capacity {
            return Err(match chunking {
                Chunking::Fixed(s) => format!(
                    "the header counts {count} points, and the {n} chunks of {s} points of the \
                     chunk table hold at most {capacity}"
                ),
                _ => format!(
                    "the header counts {count} points, and the {n} chunks of the chunk table hold \
                     {capacity}"
                ),
            });
        }
        // Those that the count needs: a table may have millions more.
        let mut held = 0u64;
        let needed = self.entries.iter().take_while(|e| {
            let more = held < count;
            held += match chunking {
                Chunking::Fixed(s) => u64::from(s),
                _ => e.points,
            };
            more
        });
        let mut units = Vec::with_capacity(needed.count());
        let mut first = 0u64;
        let mut at = self.start;
        for (i, e) in self.entries.iter().enumerate() {
            if first >= count {
                break;
            }
            let held = match chunking {
                Chunking::Fixed(s) if (i as u64) + 1 < n => Held::Exactly(u64::from(s)),
                Chunking::Fixed(s) => Held::AtMost(u64::from(s)),
                _ => Held::Exactly(e.points),
            };
            let points = match held {
                Held::Exactly(p) | Held::AtMost(p) => p,
            };
            let end = (first + points).min(count);
            units.push(Unit {
                records: first..end,
                bytes: at..at + e.bytes,
                coding: Coding::Chunk(held),
            });
            first = end;
            at += e.bytes;
        }
        let beyond = (n > 0 && count < at_least).then_some(Beyond {
            chunks: n,
            held: at_least,
        });
        Ok((units, beyond))
    }
}

/// Chunks that hold more points than the count of the header (IO-24).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Beyond {
    /// The chunks of the table.
    pub(crate) chunks: u64,
    /// The points they hold at least.
    pub(crate) held: u64,
}

/// The unit of a file read one chunk after the other: `count` records from
/// the bytes `bytes`.
pub(crate) fn sequential_unit(chunking: Chunking, count: u64, bytes: Range<u64>) -> Unit {
    let chunk = match chunking {
        Chunking::Fixed(s) => u64::from(s),
        _ => u64::MAX,
    };
    Unit {
        records: 0..count,
        bytes,
        coding: Coding::Sequential(chunk),
    }
}

/// The layers of `laz`'s layered decompression (IO-30) that hold the bytes
/// of a record of point format 6 to 10 that `decode` reads, as bits of a
/// [`DecompressionSelection`]: X, Y, the return numbers and the scanner
/// channel are always decoded; every other byte of the point belongs to one
/// layer, those of RGB, NIR, the wave packet and the extra bytes to theirs.
/// For the byte at offset 15, which holds the scanner channel in bits 4 and
/// 5 and the flags in the others, `bits` says which bits are read.
fn layer_of_byte(format: PointFormat, byte: usize, bits: u8) -> u32 {
    type S = DecompressionSelection;
    let after_point = || {
        // The items after POINT14, in LASzip's order.
        let mut at = 30;
        let mut layers = Vec::new();
        if format.has_rgb() {
            layers.push((at..at + 6, S::RGB));
            at += 6;
        }
        if format.has_nir() {
            layers.push((at..at + 2, S::NIR));
            at += 2;
        }
        if format.read_as() != format {
            layers.push((at..at + 29, S::WAVEPACKET));
        }
        layers
            .into_iter()
            .find(|(r, _)| r.contains(&byte))
            .map_or(S::ALL_EXTRA_BYTES, |(_, l)| l)
    };
    match byte {
        0..=7 | 14 => S::XY_RETURNS_CHANNEL,
        8..=11 => S::Z,
        12..=13 => S::INTENSITY,
        15 if bits & !0x30 == 0 => S::XY_RETURNS_CHANNEL,
        15 => S::FLAGS,
        16 => S::CLASSIFICATION,
        17 => S::USER_DATA,
        18..=19 => S::SCAN_ANGLE,
        20..=21 => S::POINT_SOURCE_ID,
        22..=29 => S::GPS_TIME,
        _ => after_point(),
    }
}

/// The layers that hold the values of one column of a record of point
/// format 6 to 10, as bits of a [`DecompressionSelection`].
pub(crate) fn layers(format: PointFormat, decode: Decode) -> u32 {
    let bytes = |offset: usize, width: usize| -> u32 {
        (offset..offset + width).fold(0, |l, b| l | layer_of_byte(format, b, 0xFF))
    };
    match decode {
        Decode::U8(o) | Decode::I8(o) => bytes(o, 1),
        Decode::U16(o) | Decode::I16(o) => bytes(o, 2),
        Decode::U32(o) | Decode::I32(o) | Decode::F32(o) => bytes(o, 4),
        Decode::U64(o) | Decode::I64(o) | Decode::F64(o) => bytes(o, 8),
        Decode::Bits {
            offset,
            shift,
            mask,
        } => layer_of_byte(format, offset, mask << shift),
        Decode::Opaque { offset, width } => bytes(offset, width),
        Decode::Zero => 0,
    }
}

/// The layers that hold the flags of `mask` (the bits of the flags column,
/// which formats 6 to 10 hold where the column does, in the byte at offset
/// 15), as bits of a [`DecompressionSelection`].
pub(crate) fn flag_layers(format: PointFormat, mask: u8) -> u32 {
    if mask == 0 {
        0
    } else {
        layer_of_byte(format, 15, mask)
    }
}

#[cfg(test)]
mod tests {
    use std::slice::from_ref;

    use super::*;
    use laz::LazVlrBuilder;

    fn record(format: u8, extra: u16) -> Vec<u8> {
        let vlr = LazVlrBuilder::default()
            .with_point_format(format, extra)
            .unwrap()
            .build();
        let mut out = Vec::new();
        vlr.write_to(&mut out).unwrap();
        out
    }

    /// The chunks that a table counts are read up to a limit, whatever the
    /// bytes that they are said to have (IO-33): a server may claim any.
    #[test]
    fn a_table_counts_so_many_chunks_and_no_more() {
        let table = |n: u32| {
            let mut bytes = vec![0; 4];
            bytes.extend(n.to_le_bytes());
            decode_table(&bytes, false, 1, 1 << 50)
        };
        assert_eq!(table(MAX_CHUNKS), Err(TableFault::Short));
        let Err(TableFault::Unusable(reason)) = table(MAX_CHUNKS + 1) else {
            panic!()
        };
        assert!(reason.contains("10000001 chunks, more than the 10000000"));
        // IO-33 says so: 800 MB at the limit.
        assert_eq!(listed_bytes(MAX_CHUNKS), 80 * u64::from(MAX_CHUNKS));
    }

    #[test]
    fn the_items_of_every_format_are_those_laszip_writes() {
        for id in 0..=10u8 {
            let format = PointFormat::new(id).unwrap();
            for extra in [0u16, 3] {
                let laz = Laz::from_record(&record(id, extra), format, format.size() + extra)
                    .unwrap_or_else(|e| panic!("{id} {extra}: {e:?}"));
                assert_eq!(laz.record_size, usize::from(format.size() + extra));
                assert_eq!(laz.layered, id >= 6);
                assert_eq!(laz.chunking, Chunking::Fixed(50_000));
                // Another length, another format: refused.
                assert!(matches!(
                    Laz::from_record(&record(id, extra), format, format.size() + extra + 1),
                    Err(RecordFault::Invalid(_))
                ));
                let other = PointFormat::new((id + 1) % 11).unwrap();
                assert!(Laz::from_record(&record(id, extra), other, other.size() + extra).is_err());
            }
        }
    }

    #[test]
    fn records_that_laz_cannot_decode_are_refused() {
        let good = record(1, 0);
        let mut coder = good.clone();
        coder[2] = 1;
        assert!(matches!(
            Laz::from_record(&coder, PointFormat::new(1).unwrap(), 28),
            Err(RecordFault::Invalid(m)) if m.contains("coder 1")
        ));
        for (compressor, unsupported) in [(0u16, true), (4, true), (3, false)] {
            let mut r = good.clone();
            r[..2].copy_from_slice(&compressor.to_le_bytes());
            let e = Laz::from_record(&r, PointFormat::new(1).unwrap(), 28).unwrap_err();
            assert_eq!(
                matches!(e, RecordFault::Unsupported(_)),
                unsupported,
                "{e:?}"
            );
        }
        // An item version that laz does not decode.
        let mut version = good.clone();
        version[34 + 4..34 + 6].copy_from_slice(&5u16.to_le_bytes());
        assert!(matches!(
            Laz::from_record(&version, PointFormat::new(1).unwrap(), 28),
            Err(RecordFault::Unsupported(_))
        ));
        // A chunk size of 0 or 2^32 - 1 means chunks of variable size; the
        // compressor 1, no chunks.
        let mut variable = good.clone();
        variable[12..16].copy_from_slice(&0u32.to_le_bytes());
        let laz = Laz::from_record(&variable, PointFormat::new(1).unwrap(), 28).unwrap();
        assert_eq!(laz.chunking, Chunking::Variable);
        let mut none = good.clone();
        none[..2].copy_from_slice(&1u16.to_le_bytes());
        let laz = Laz::from_record(&none, PointFormat::new(1).unwrap(), 28).unwrap();
        assert_eq!(laz.chunking, Chunking::None);
        // Too short to hold its fields.
        for len in 0..good.len() {
            assert!(Laz::from_record(&good[..len], PointFormat::new(1).unwrap(), 28).is_err());
        }
    }

    #[test]
    fn every_byte_of_a_layered_record_has_a_layer() {
        type S = DecompressionSelection;
        for id in 6..=10u8 {
            let format = PointFormat::new(id).unwrap();
            let size = usize::from(format.size());
            for byte in 0..size + 4 {
                let l = layer_of_byte(format, byte, 0xFF);
                let expected = if byte >= size {
                    S::ALL_EXTRA_BYTES
                } else if byte
                    >= 30 + 6 * usize::from(format.has_rgb()) + 2 * usize::from(format.has_nir())
                {
                    S::WAVEPACKET
                } else {
                    l
                };
                assert_eq!(l, expected, "format {id} byte {byte}");
            }
            // The scanner channel alone is always decoded; a flag is not.
            assert_eq!(layer_of_byte(format, 15, 0x30), S::XY_RETURNS_CHANNEL);
            for flag in lasrust_core::flags::Flag::ALL {
                assert_eq!(flag_layers(format, flag.mask()), S::FLAGS, "{flag:?}");
            }
        }
        let f8 = PointFormat::new(8).unwrap();
        assert_eq!(layers(f8, Decode::U16(34)), S::RGB);
        assert_eq!(layers(f8, Decode::U16(36)), S::NIR);
        assert_eq!(layers(f8, Decode::F64(22)), S::GPS_TIME);
        assert_eq!(layers(f8, Decode::Zero), 0);
        // A field across two layers needs both.
        assert_eq!(layers(f8, Decode::U32(10)), S::Z | S::INTENSITY);
    }

    /// The records of a LAS fixture of format 8 and their LASzip items, and
    /// the records compressed by laz into one layered chunk.
    fn format_8_chunk() -> (Vec<u8>, Laz, Vec<u8>) {
        use ::laz::record::{LayeredPointRecordCompressor, RecordCompressor};
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/data/synthetic/formats/las1.4_pdrf8.las");
        let las = std::fs::read(path).unwrap();
        let start = u32::from_le_bytes(las[96..100].try_into().unwrap()) as usize;
        let records = las[start..start + 100 * 38].to_vec();
        let mut compressor = LayeredPointRecordCompressor::new(Cursor::new(Vec::new()));
        compressor
            .set_fields_from(
                &::laz::LazItemRecordBuilder::default_for_point_format_id(8, 0).unwrap(),
            )
            .unwrap();
        compressor.compress_many(&records).unwrap();
        compressor.done().unwrap();
        let chunk = compressor.into_inner().into_inner();
        let format = PointFormat::new(8).unwrap();
        let laz = Laz::from_record(&record(8, 0), format, 38).unwrap();
        (records, laz, chunk)
    }

    /// IO-30: a layer that is not selected is not decoded, and its fields
    /// keep the values of the first point of the chunk in every record. The
    /// records are appended to a buffer that holds other values, which stay.
    #[test]
    fn skipped_layers_leave_the_values_of_the_first_point() {
        type S = DecompressionSelection;
        let (records, laz, chunk) = format_8_chunk();
        let unit = Unit::chunk(0..100, 0..chunk.len() as u64);
        let mut out = Records::new(77 + records.len());
        out.kept = vec![0xAA; 77];
        let z_only = DecompressionSelection(S::Z);
        laz.decode_unit(&unit, &chunk, from_ref(&(0..100)), z_only, &mut out)
            .unwrap();
        assert_eq!(out.kept[..77], [0xAA; 77]);
        let decoded = &out.kept[77..];
        assert_eq!(decoded.len(), records.len());
        let field = |r: &[u8], i: usize, range: Range<usize>| r[i * 38..][range].to_vec();
        let mut stale = 0;
        for i in 0..100 {
            // X, Y, Z, the return numbers decoded.
            assert_eq!(field(decoded, i, 0..12), field(&records, i, 0..12), "{i}");
            assert_eq!(field(decoded, i, 14..15), field(&records, i, 14..15));
            // Intensity, classification, GPS time, RGB and NIR: those of
            // the first point.
            for r in [12..14, 16..17, 22..30, 30..38] {
                assert_eq!(field(decoded, i, r.clone()), field(&records, 0, r.clone()));
                stale += usize::from(field(&records, i, r.clone()) != field(&records, 0, r));
            }
        }
        assert!(stale > 300, "{stale} stale fields");
        // Every layer: the records.
        let mut out = Records::new(3 + records.len());
        out.kept = vec![0x55; 3];
        laz.decode_unit(&unit, &chunk, from_ref(&(0..100)), S::all(), &mut out)
            .unwrap();
        assert_eq!(out.kept[3..], records[..]);
        // The first 7 only.
        let mut out = Records::new(7 * 38);
        laz.decode_unit(&unit, &chunk, from_ref(&(0..7)), S::all(), &mut out)
            .unwrap();
        assert_eq!(out.kept[..], records[..7 * 38]);
    }

    /// The buffer of the records at most doubles as they are decoded, never
    /// taking what the read asks for at once, and ends no larger than that.
    #[test]
    fn records_grow_by_what_was_decoded_up_to_what_is_asked_for() {
        let (block, most) = (1 << 20, (5 << 20) + 7);
        let mut records = Records::new(most);
        assert_eq!(records.kept.capacity(), 0);
        while records.kept.len() < most {
            let decoded = records.kept.len();
            records.grow(block.min(most - decoded)).fill(1);
            assert!(records.kept.capacity() <= (2 * decoded).max(block));
            assert!(records.kept.capacity() <= most);
        }
        assert_eq!(records.kept, vec![1; most]);
        // Asked for by a header that lies: one block.
        let mut records = Records::new(usize::MAX);
        records.grow(block);
        assert_eq!(records.kept.capacity(), block);
    }

    #[test]
    fn chunk_tables_that_lie_are_unusable() {
        // A table written by laz: three chunks of variable size.
        let entries = [(10u64, 400u64), (20, 500), (5, 300)];
        let mut table = laz::laszip::ChunkTable::default();
        for (points, bytes) in entries {
            table.push(laz::laszip::ChunkTableEntry {
                point_count: points,
                byte_count: bytes,
            });
        }
        let vlr = LazVlrBuilder::default()
            .with_point_format(6, 0)
            .unwrap()
            .with_variable_chunk_size()
            .build();
        let mut bytes = Vec::new();
        table.write_to(&mut bytes, &vlr).unwrap();
        let decoded = decode_table(&bytes, true, 30, 1200).unwrap();
        assert_eq!(
            decoded,
            entries.map(|(points, bytes)| Entry { points, bytes })
        );
        // Every truncation is short or unusable, never a panic.
        for end in 0..bytes.len() {
            assert!(
                decode_table(&bytes[..end], true, 30, 1200).is_err(),
                "{end}"
            );
        }
        // Chunks beyond the region, smaller than a record, more chunks than
        // the region holds, another version.
        assert!(matches!(
            decode_table(&bytes, true, 30, 1199),
            Err(TableFault::Unusable(_))
        ));
        assert!(matches!(
            decode_table(&bytes, true, 301, 1200),
            Err(TableFault::Unusable(_))
        ));
        let mut many = bytes.clone();
        many[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            decode_table(&many, true, 30, 1200),
            Err(TableFault::Unusable(m)) if m.contains("4294967295")
        ));
        let mut version = bytes.clone();
        version[0] = 1;
        assert!(matches!(
            decode_table(&version, true, 30, 1200),
            Err(TableFault::Unusable(_))
        ));
    }

    #[test]
    fn the_count_a_table_allows_and_its_units() {
        let table = |entries: &[(u64, u64)]| Table {
            start: 100,
            entries: entries
                .iter()
                .map(|&(points, bytes)| Entry { points, bytes })
                .collect(),
        };
        let fixed = table(&[(0, 50), (0, 60), (0, 70)]);
        let c = Chunking::Fixed(10);
        assert!(!fixed.sums().allows(c, 20));
        assert!(fixed.sums().allows(c, 21));
        assert!(fixed.sums().allows(c, 30));
        assert!(!fixed.sums().allows(c, 31));
        let (units, beyond) = fixed.units(c, 25).unwrap();
        assert_eq!(beyond, None);
        assert_eq!(
            units
                .iter()
                .map(|u| (u.records.clone(), u.bytes.clone()))
                .collect::<Vec<_>>(),
            [(0..10, 100..150), (10..20, 150..210), (20..25, 210..280)]
        );
        assert_eq!(units[2].coding, Coding::Chunk(Held::AtMost(10)));
        assert_eq!(units[1].coding, Coding::Chunk(Held::Exactly(10)));
        // Fewer points than the chunks hold: the chunks needed, a warning.
        let (units, beyond) = fixed.units(c, 15).unwrap();
        assert_eq!(units.len(), 2);
        // Room for no other: the catalog may keep the list (D74).
        let many = table(&vec![(0, 50); 10_000]);
        assert!(many.units(c, 15).unwrap().0.capacity() < 10);
        assert_eq!(units[1].records, 10..15);
        assert_eq!(units[1].coding, Coding::Chunk(Held::Exactly(10)));
        assert_eq!(
            beyond,
            Some(Beyond {
                chunks: 3,
                held: 21
            })
        );
        assert!(fixed.units(c, 31).is_err());
        assert_eq!(fixed.units(c, 0).unwrap().0, []);
        // Variable chunks: the sum of their counts.
        let variable = table(&[(4, 50), (6, 60)]);
        assert!(variable.sums().allows(Chunking::Variable, 10));
        assert!(!variable.sums().allows(Chunking::Variable, 9));
        let (units, beyond) = variable.units(Chunking::Variable, 7).unwrap();
        assert_eq!(units[1].records, 4..7);
        assert_eq!(units[1].coding, Coding::Chunk(Held::Exactly(6)));
        assert_eq!(
            beyond,
            Some(Beyond {
                chunks: 2,
                held: 10
            })
        );
        assert!(variable.units(Chunking::Variable, 11).is_err());
        // No chunk: no point.
        let empty = table(&[]);
        assert!(empty.sums().allows(c, 0) && !empty.sums().allows(c, 1));
        assert_eq!(empty.units(c, 0).unwrap(), (vec![], None));
    }
}
