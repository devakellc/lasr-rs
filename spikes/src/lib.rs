//! Code shared by the measurement programs of P0-4 and P0-5: a minimal LAS
//! 1.4 header reader for LAZ files, decoding with the `laz` crate, unpacking
//! of point format 6 and 7 records into columns (DM-2), checksums and timing.
//!
//! Throwaway code: it reads the one benchmark file it was written for and
//! refuses what it does not handle.

pub mod delaunay;
pub mod ept;
pub mod remote;
pub mod sigv4;

use std::io::Cursor;
use std::ops::Range;
use std::time::Instant;

use laz::laszip::{ChunkTable, ChunkTableEntry};
use laz::record::{
    LayeredPointRecordDecompressor, RecordDecompressor, SequentialPointRecordDecompressor,
};
use laz::{DecompressionSelection, LasZipDecompressor, LazVlr};
use rayon::prelude::*;

/// Size of the LAS record of point format 6.
pub const FORMAT6_LEN: usize = 30;
/// Size of the LAS record of point format 7: format 6 and RGB.
pub const FORMAT7_LEN: usize = 36;

/// A LAZ file read whole in memory, with what is needed to decode it.
pub struct LazFile {
    pub data: Vec<u8>,
    pub point_format: u8,
    pub record_len: usize,
    pub points: usize,
    pub scale: [f64; 3],
    pub offset: [f64; 3],
    /// Minimum and maximum X, Y, Z of the header.
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub vlr: LazVlr,
    /// Offset of the point data: where the 8-byte chunk table offset is.
    pub point_data: usize,
    pub chunks: Vec<Chunk>,
}

/// How a chunk is decoded.
#[derive(Clone, Copy, Debug)]
pub enum ChunkDecoder {
    /// `laz::par_decompress_selective` on a table of one chunk.
    OneChunkTable,
    /// `laz::record::LayeredPointRecordDecompressor` (or the sequential one
    /// for items before version 3) on a cursor over the chunk.
    Records,
}

/// One LAZ chunk: its bytes in [`LazFile::data`] and its points.
#[derive(Clone, Debug)]
pub struct Chunk {
    pub bytes: Range<usize>,
    pub first: usize,
    pub count: usize,
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn f64_at(b: &[u8], o: usize) -> f64 {
    f64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

impl LazFile {
    /// Reads the whole file, its header, its LASzip record and its chunk
    /// table.
    pub fn open(path: &str) -> Result<Self, String> {
        let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        if data.len() < 375 || &data[0..4] != b"LASF" {
            return Err(format!("{path}: not a LAS 1.4 file"));
        }
        let (major, minor) = (data[24], data[25]);
        if (major, minor) != (1, 4) {
            return Err(format!("{path}: LAS {major}.{minor}, only 1.4 is handled"));
        }
        let header_size = usize::from(u16_at(&data, 94));
        let point_data = u32_at(&data, 96) as usize;
        let vlr_count = u32_at(&data, 100) as usize;
        let point_format = data[104] & 0x3f;
        let record_len = usize::from(u16_at(&data, 105));
        let points = usize::try_from(u64_at(&data, 247)).map_err(|e| e.to_string())?;
        let at = |o| f64_at(&data, o);
        let scale = [at(131), at(139), at(147)];
        let offset = [at(155), at(163), at(171)];
        let max = [at(179), at(195), at(211)];
        let min = [at(187), at(203), at(219)];
        if point_format != 6 || record_len != FORMAT6_LEN {
            return Err(format!(
                "{path}: point format {point_format} of {record_len} bytes, only 6 of 30 is handled"
            ));
        }

        let mut vlr = None;
        let mut pos = header_size;
        for _ in 0..vlr_count {
            let user_id = &data[pos + 2..pos + 18];
            let record_id = u16_at(&data, pos + 18);
            let length = usize::from(u16_at(&data, pos + 20));
            let body = &data[pos + 54..pos + 54 + length];
            if user_id.starts_with(LazVlr::USER_ID.as_bytes()) && record_id == LazVlr::RECORD_ID {
                vlr = Some(LazVlr::from_buffer(body).map_err(|e| e.to_string())?);
            }
            pos += 54 + length;
        }
        let vlr = vlr.ok_or_else(|| format!("{path}: no LASzip record"))?;
        if vlr.items_size() as usize != record_len {
            return Err(format!("{path}: LASzip items do not match the record"));
        }

        // The chunk table. With fixed-size chunks, the point count of the
        // last chunk is derived from the header (IO-29).
        let mut cursor = Cursor::new(&data[..]);
        cursor.set_position(point_data as u64);
        let table = ChunkTable::read_from(&mut cursor, &vlr).map_err(|e| e.to_string())?;
        let mut chunks = Vec::with_capacity(table.len());
        let mut byte = point_data + ChunkTable::OFFSET_SIZE;
        let mut first = 0;
        for (i, entry) in table.as_ref().iter().enumerate() {
            let count = if i + 1 == table.len() && !vlr.uses_variable_size_chunks() {
                points - first
            } else {
                entry.point_count as usize
            };
            let end = byte + entry.byte_count as usize;
            chunks.push(Chunk {
                bytes: byte..end,
                first,
                count,
            });
            byte = end;
            first += count;
        }
        if first != points {
            return Err(format!(
                "{path}: chunk table has {first} points, header {points}"
            ));
        }

        Ok(Self {
            data,
            point_format,
            record_len,
            points,
            scale,
            offset,
            min,
            max,
            vlr,
            point_data,
            chunks,
        })
    }

    /// Decodes the whole file with the sequential decompressor of `laz`.
    pub fn decode_sequential(&self, selection: DecompressionSelection, out: &mut [u8]) {
        let mut source = Cursor::new(&self.data[..]);
        source.set_position(self.point_data as u64);
        let mut decompressor = LasZipDecompressor::selective(source, self.vlr.clone(), selection)
            .expect("cannot start the decompressor");
        decompressor
            .decompress_many(out)
            .expect("decompression failed");
    }

    /// Decodes one chunk from memory into `out`, which holds its records, with
    /// `laz::par_decompress_selective` on a table of one chunk.
    pub fn decode_chunk(&self, chunk: &Chunk, selection: DecompressionSelection, out: &mut [u8]) {
        let entry = ChunkTableEntry {
            point_count: chunk.count as u64,
            byte_count: chunk.bytes.len() as u64,
        };
        // A table of one chunk: `laz` decodes it on the calling thread when
        // that thread is in a rayon pool.
        laz::par_decompress_selective(
            &self.data[chunk.bytes.clone()],
            out,
            &self.vlr,
            std::slice::from_ref(&entry),
            selection,
        )
        .expect("decompression failed");
    }

    /// The same with the public record decompressors of `laz`, on a cursor
    /// over the bytes of the chunk: no rayon involved.
    pub fn decode_chunk_records(
        &self,
        chunk: &Chunk,
        selection: DecompressionSelection,
        out: &mut [u8],
    ) {
        let input = Cursor::new(&self.data[chunk.bytes.clone()]);
        let layered = self.vlr.items().iter().all(|item| item.version() >= 3);
        let mut decompressor: Box<dyn RecordDecompressor<_>> = if layered {
            Box::new(LayeredPointRecordDecompressor::new(input))
        } else {
            Box::new(SequentialPointRecordDecompressor::new(input))
        };
        decompressor
            .set_fields_from(self.vlr.items())
            .expect("unsupported LAZ items");
        decompressor.set_selection(selection);
        decompressor
            .decompress_many(out)
            .expect("decompression failed");
    }

    fn decode_chunk_with(
        &self,
        how: ChunkDecoder,
        chunk: &Chunk,
        selection: DecompressionSelection,
        out: &mut [u8],
    ) {
        match how {
            ChunkDecoder::OneChunkTable => self.decode_chunk(chunk, selection, out),
            ChunkDecoder::Records => self.decode_chunk_records(chunk, selection, out),
        }
    }

    /// Each chunk with its part of `out`, which holds the records of all.
    fn jobs<'a>(&'a self, out: &'a mut [u8]) -> Vec<(&'a Chunk, &'a mut [u8])> {
        let mut jobs = Vec::with_capacity(self.chunks.len());
        let mut rest = out;
        for chunk in &self.chunks {
            let (head, tail) = rest.split_at_mut(chunk.count * self.record_len);
            jobs.push((chunk, head));
            rest = tail;
        }
        jobs
    }

    /// Decodes the whole file chunk by chunk on the current rayon pool, each
    /// chunk into its part of `out` (IO-29).
    pub fn decode_parallel(
        &self,
        how: ChunkDecoder,
        selection: DecompressionSelection,
        out: &mut [u8],
    ) {
        self.jobs(out)
            .into_par_iter()
            .for_each(|(chunk, out)| self.decode_chunk_with(how, chunk, selection, out));
    }

    /// Decodes the whole file chunk by chunk on the calling thread.
    pub fn decode_loop(
        &self,
        how: ChunkDecoder,
        selection: DecompressionSelection,
        out: &mut [u8],
    ) {
        for (chunk, out) in self.jobs(out) {
            self.decode_chunk_with(how, chunk, selection, out);
        }
    }

    /// Decodes the whole file chunk by chunk on the current rayon pool and
    /// unpacks each chunk into new columns: the loading of a point cloud.
    /// Each thread decodes into its own scratch buffer, with the record
    /// decompressor. With `pruned`, only the columns of the attributes that
    /// are always decoded and of Z and classification are made and filled.
    pub fn load(&self, selection: DecompressionSelection, pruned: bool) -> Columns {
        let mut columns = if pruned {
            Columns::zeroed_pruned(self.points)
        } else {
            Columns::zeroed(self.points, false)
        };
        let mut jobs = Vec::with_capacity(self.chunks.len());
        let mut rest = columns.as_mut();
        for chunk in &self.chunks {
            let (head, tail) = rest.split_at(chunk.count);
            jobs.push((chunk, head));
            rest = tail;
        }
        jobs.into_par_iter()
            .for_each_init(Vec::new, |scratch, (chunk, out)| {
                scratch.resize(chunk.count * self.record_len, 0);
                self.decode_chunk_records(chunk, selection, scratch);
                if pruned {
                    unpack_pruned(scratch, out);
                } else {
                    unpack(scratch, false, out);
                }
            });
        columns
    }
}

/// The attributes of point formats 6 and 7 as columns (DM-2): coordinates
/// as scaled `i32`, the six flags packed in one `u8`.
#[derive(Default)]
pub struct Columns {
    pub x: Vec<i32>,
    pub y: Vec<i32>,
    pub z: Vec<i32>,
    pub intensity: Vec<u16>,
    pub return_number: Vec<u8>,
    pub number_of_returns: Vec<u8>,
    pub classification: Vec<u8>,
    pub user_data: Vec<u8>,
    pub scan_angle: Vec<i16>,
    pub point_source_id: Vec<u16>,
    pub gps_time: Vec<f64>,
    pub scanner_channel: Vec<u8>,
    /// Bits 0 to 3: synthetic, keypoint, withheld, overlap; bit 4: scan
    /// direction; bit 5: edge of flight line.
    pub flags: Vec<u8>,
    /// Empty for format 6.
    pub red: Vec<u16>,
    pub green: Vec<u16>,
    pub blue: Vec<u16>,
}

/// Mutable views of a range of points of [`Columns`].
#[derive(Default)]
pub struct ColumnsMut<'a> {
    pub x: &'a mut [i32],
    pub y: &'a mut [i32],
    pub z: &'a mut [i32],
    pub intensity: &'a mut [u16],
    pub return_number: &'a mut [u8],
    pub number_of_returns: &'a mut [u8],
    pub classification: &'a mut [u8],
    pub user_data: &'a mut [u8],
    pub scan_angle: &'a mut [i16],
    pub point_source_id: &'a mut [u16],
    pub gps_time: &'a mut [f64],
    pub scanner_channel: &'a mut [u8],
    pub flags: &'a mut [u8],
    pub red: &'a mut [u16],
    pub green: &'a mut [u16],
    pub blue: &'a mut [u16],
}

impl Columns {
    /// Columns of `n` points, filled with zeros, with RGB or not.
    pub fn zeroed(n: usize, rgb: bool) -> Self {
        let m = if rgb { n } else { 0 };
        Self {
            x: vec![0; n],
            y: vec![0; n],
            z: vec![0; n],
            intensity: vec![0; n],
            return_number: vec![0; n],
            number_of_returns: vec![0; n],
            classification: vec![0; n],
            user_data: vec![0; n],
            scan_angle: vec![0; n],
            point_source_id: vec![0; n],
            gps_time: vec![0.0; n],
            scanner_channel: vec![0; n],
            flags: vec![0; n],
            red: vec![0; m],
            green: vec![0; m],
            blue: vec![0; m],
        }
    }

    /// Columns of `n` points for X, Y, Z, return number, number of returns,
    /// scanner channel and classification only; the others are empty.
    pub fn zeroed_pruned(n: usize) -> Self {
        Self {
            x: vec![0; n],
            y: vec![0; n],
            z: vec![0; n],
            return_number: vec![0; n],
            number_of_returns: vec![0; n],
            classification: vec![0; n],
            scanner_channel: vec![0; n],
            ..Self::default()
        }
    }

    /// Fills every column with a sentinel, so that a value not written by
    /// the next run is seen.
    pub fn fill_sentinel(&mut self) {
        let b = 0xa5u8;
        self.x.fill(i32::from_le_bytes([b; 4]));
        self.y.fill(i32::from_le_bytes([b; 4]));
        self.z.fill(i32::from_le_bytes([b; 4]));
        self.intensity.fill(u16::from_le_bytes([b; 2]));
        self.return_number.fill(b);
        self.number_of_returns.fill(b);
        self.classification.fill(b);
        self.user_data.fill(b);
        self.scan_angle.fill(i16::from_le_bytes([b; 2]));
        self.point_source_id.fill(u16::from_le_bytes([b; 2]));
        self.gps_time.fill(f64::from_le_bytes([b; 8]));
        self.scanner_channel.fill(b);
        self.flags.fill(b);
        self.red.fill(u16::from_le_bytes([b; 2]));
        self.green.fill(u16::from_le_bytes([b; 2]));
        self.blue.fill(u16::from_le_bytes([b; 2]));
    }

    pub fn as_mut(&mut self) -> ColumnsMut<'_> {
        ColumnsMut {
            x: &mut self.x,
            y: &mut self.y,
            z: &mut self.z,
            intensity: &mut self.intensity,
            return_number: &mut self.return_number,
            number_of_returns: &mut self.number_of_returns,
            classification: &mut self.classification,
            user_data: &mut self.user_data,
            scan_angle: &mut self.scan_angle,
            point_source_id: &mut self.point_source_id,
            gps_time: &mut self.gps_time,
            scanner_channel: &mut self.scanner_channel,
            flags: &mut self.flags,
            red: &mut self.red,
            green: &mut self.green,
            blue: &mut self.blue,
        }
    }

    pub fn len(&self) -> usize {
        self.x.len()
    }

    pub fn is_empty(&self) -> bool {
        self.x.is_empty()
    }

    /// Bytes per point of these columns.
    pub fn bytes_per_point(&self) -> usize {
        let rgb = if self.red.is_empty() { 0 } else { 6 };
        12 + 2 + 1 + 1 + 1 + 1 + 2 + 2 + 8 + 1 + 1 + rgb
    }
}

fn split<T>(s: &mut [T], n: usize) -> (&mut [T], &mut [T]) {
    if s.is_empty() {
        (Default::default(), Default::default())
    } else {
        s.split_at_mut(n)
    }
}

impl<'a> ColumnsMut<'a> {
    /// The first `n` points and the others.
    pub fn split_at(self, n: usize) -> (ColumnsMut<'a>, ColumnsMut<'a>) {
        let mut a = ColumnsMut::default();
        let mut b = ColumnsMut::default();
        (a.x, b.x) = split(self.x, n);
        (a.y, b.y) = split(self.y, n);
        (a.z, b.z) = split(self.z, n);
        (a.intensity, b.intensity) = split(self.intensity, n);
        (a.return_number, b.return_number) = split(self.return_number, n);
        (a.number_of_returns, b.number_of_returns) = split(self.number_of_returns, n);
        (a.classification, b.classification) = split(self.classification, n);
        (a.user_data, b.user_data) = split(self.user_data, n);
        (a.scan_angle, b.scan_angle) = split(self.scan_angle, n);
        (a.point_source_id, b.point_source_id) = split(self.point_source_id, n);
        (a.gps_time, b.gps_time) = split(self.gps_time, n);
        (a.scanner_channel, b.scanner_channel) = split(self.scanner_channel, n);
        (a.flags, b.flags) = split(self.flags, n);
        (a.red, b.red) = split(self.red, n);
        (a.green, b.green) = split(self.green, n);
        (a.blue, b.blue) = split(self.blue, n);
        (a, b)
    }

    pub fn len(&self) -> usize {
        self.x.len()
    }

    pub fn is_empty(&self) -> bool {
        self.x.is_empty()
    }
}

/// Unpacks LAS records of format 6 (`rgb` false, 30 bytes) or 7 (`rgb`
/// true, 36 bytes) into `out`, which has room for exactly these points.
pub fn unpack(records: &[u8], rgb: bool, mut out: ColumnsMut<'_>) {
    let n = out.len();
    for len in [
        out.y.len(),
        out.z.len(),
        out.intensity.len(),
        out.return_number.len(),
        out.number_of_returns.len(),
        out.classification.len(),
        out.user_data.len(),
        out.scan_angle.len(),
        out.point_source_id.len(),
        out.gps_time.len(),
        out.scanner_channel.len(),
        out.flags.len(),
    ] {
        assert_eq!(len, n);
    }
    if rgb {
        assert!(out.red.len() == n && out.green.len() == n && out.blue.len() == n);
        let (records, rest) = records.as_chunks::<FORMAT7_LEN>();
        assert!(rest.is_empty() && records.len() == n);
        for (i, r) in records.iter().enumerate() {
            let (base, color) = r.split_at(FORMAT6_LEN);
            unpack_one(base.try_into().unwrap(), i, &mut out);
            out.red[i] = u16::from_le_bytes([color[0], color[1]]);
            out.green[i] = u16::from_le_bytes([color[2], color[3]]);
            out.blue[i] = u16::from_le_bytes([color[4], color[5]]);
        }
    } else {
        let (records, rest) = records.as_chunks::<FORMAT6_LEN>();
        assert!(rest.is_empty() && records.len() == n);
        for (i, r) in records.iter().enumerate() {
            unpack_one(r, i, &mut out);
        }
    }
}

#[inline(always)]
fn unpack_one(r: &[u8; FORMAT6_LEN], i: usize, out: &mut ColumnsMut<'_>) {
    out.x[i] = i32::from_le_bytes([r[0], r[1], r[2], r[3]]);
    out.y[i] = i32::from_le_bytes([r[4], r[5], r[6], r[7]]);
    out.z[i] = i32::from_le_bytes([r[8], r[9], r[10], r[11]]);
    out.intensity[i] = u16::from_le_bytes([r[12], r[13]]);
    out.return_number[i] = r[14] & 0x0f;
    out.number_of_returns[i] = r[14] >> 4;
    // Classification flags in bits 0 to 3, scanner channel in 4 and 5, scan
    // direction in 6, edge of flight line in 7.
    let b = r[15];
    out.flags[i] = (b & 0x0f) | ((b >> 2) & 0x30);
    out.scanner_channel[i] = (b >> 4) & 0x03;
    out.classification[i] = r[16];
    out.user_data[i] = r[17];
    out.scan_angle[i] = i16::from_le_bytes([r[18], r[19]]);
    out.point_source_id[i] = u16::from_le_bytes([r[20], r[21]]);
    out.gps_time[i] = f64::from_le_bytes(r[22..30].try_into().unwrap());
}

/// Unpacks `records` into `out` on the current rayon pool, in pieces of
/// `PIECE` points.
pub fn unpack_parallel(records: &[u8], rgb: bool, out: ColumnsMut<'_>) {
    let len = if rgb { FORMAT7_LEN } else { FORMAT6_LEN };
    let mut jobs = Vec::new();
    let (mut records, mut out) = (records, out);
    while !out.is_empty() {
        let n = PIECE.min(out.len());
        let (r, r_rest) = records.split_at(n * len);
        let (o, o_rest) = out.split_at(n);
        jobs.push((r, o));
        (records, out) = (r_rest, o_rest);
    }
    jobs.into_par_iter().for_each(|(r, o)| unpack(r, rgb, o));
}

/// Unpacks only X, Y, Z, return number, number of returns, scanner channel
/// and classification of format 6 records into `out`, made by
/// [`Columns::zeroed_pruned`].
pub fn unpack_pruned(records: &[u8], out: ColumnsMut<'_>) {
    let (records, rest) = records.as_chunks::<FORMAT6_LEN>();
    let n = out.len();
    assert!(rest.is_empty() && records.len() == n);
    for len in [
        out.y.len(),
        out.z.len(),
        out.return_number.len(),
        out.number_of_returns.len(),
        out.classification.len(),
        out.scanner_channel.len(),
    ] {
        assert_eq!(len, n);
    }
    for (i, r) in records.iter().enumerate() {
        out.x[i] = i32::from_le_bytes([r[0], r[1], r[2], r[3]]);
        out.y[i] = i32::from_le_bytes([r[4], r[5], r[6], r[7]]);
        out.z[i] = i32::from_le_bytes([r[8], r[9], r[10], r[11]]);
        out.return_number[i] = r[14] & 0x0f;
        out.number_of_returns[i] = r[14] >> 4;
        out.scanner_channel[i] = (r[15] >> 4) & 0x03;
        out.classification[i] = r[16];
    }
}

/// The LAS record of point `i` of full columns, the inverse of `unpack`.
fn repack_one(c: &Columns, i: usize, r: &mut [u8]) {
    r[0..4].copy_from_slice(&c.x[i].to_le_bytes());
    r[4..8].copy_from_slice(&c.y[i].to_le_bytes());
    r[8..12].copy_from_slice(&c.z[i].to_le_bytes());
    r[12..14].copy_from_slice(&c.intensity[i].to_le_bytes());
    r[14] = c.return_number[i] | (c.number_of_returns[i] << 4);
    let flags = c.flags[i];
    r[15] = (flags & 0x0f) | (c.scanner_channel[i] << 4) | ((flags & 0x30) << 2);
    r[16] = c.classification[i];
    r[17] = c.user_data[i];
    r[18..20].copy_from_slice(&c.scan_angle[i].to_le_bytes());
    r[20..22].copy_from_slice(&c.point_source_id[i].to_le_bytes());
    r[22..30].copy_from_slice(&c.gps_time[i].to_le_bytes());
    if r.len() == FORMAT7_LEN {
        r[30..32].copy_from_slice(&c.red[i].to_le_bytes());
        r[32..34].copy_from_slice(&c.green[i].to_le_bytes());
        r[34..36].copy_from_slice(&c.blue[i].to_le_bytes());
    }
}

/// FNV-1a over 64-bit words, fed in pieces. A piece whose length is not a
/// multiple of 8 must be the last; the digest does not depend on how the
/// stream is cut otherwise.
pub struct Digest {
    hash: u64,
    closed: bool,
}

impl Default for Digest {
    fn default() -> Self {
        Self {
            hash: 0xcbf2_9ce4_8422_2325,
            closed: false,
        }
    }
}

impl Digest {
    fn word(&mut self, w: u64) {
        self.hash = (self.hash ^ w).wrapping_mul(0x0000_0100_0000_01b3);
    }

    pub fn update(&mut self, bytes: &[u8]) {
        assert!(!self.closed, "a piece follows one of odd length");
        let (words, rest) = bytes.as_chunks::<8>();
        for w in words {
            self.word(u64::from_le_bytes(*w));
        }
        if !rest.is_empty() {
            let mut w = [0u8; 8];
            w[..rest.len()].copy_from_slice(rest);
            self.word(u64::from_le_bytes(w) ^ ((rest.len() as u64) << 56));
            self.closed = true;
        }
    }

    pub fn finish(&self) -> u64 {
        self.hash
    }
}

/// The digest of LAS records, every byte.
pub fn records_digest(records: &[u8]) -> u64 {
    let mut d = Digest::default();
    d.update(records);
    d.finish()
}

/// The digest of the fields of format 6 records that are decoded with the
/// selection of Z and classification: X, Y, Z, the return numbers, the
/// scanner channel and the classification.
pub fn decoded_digest(records: &[u8]) -> u64 {
    let mut d = Digest::default();
    for r in records.as_chunks::<FORMAT6_LEN>().0 {
        let xy = u64::from_le_bytes(r[0..8].try_into().unwrap());
        let z = u64::from(u32::from_le_bytes(r[8..12].try_into().unwrap()));
        d.word(xy);
        d.word(z | u64::from(r[14]) << 32 | u64::from(r[15] & 0x30) << 40 | u64::from(r[16]) << 48);
    }
    d.finish()
}

/// The digest of the records re-packed from full columns: equal to
/// [`records_digest`] of the records they were unpacked from when every
/// attribute of every point is right and in order.
pub fn columns_digest(c: &Columns) -> u64 {
    let len = if c.red.is_empty() {
        FORMAT6_LEN
    } else {
        FORMAT7_LEN
    };
    let mut d = Digest::default();
    let mut piece = vec![0u8; PIECE * len];
    let mut start = 0;
    while start < c.len() {
        let n = PIECE.min(c.len() - start);
        for (k, r) in piece[..n * len].chunks_exact_mut(len).enumerate() {
            repack_one(c, start + k, r);
        }
        d.update(&piece[..n * len]);
        start += n;
    }
    d.finish()
}

/// [`decoded_digest`] computed from columns, full or pruned.
pub fn columns_decoded_digest(c: &Columns) -> u64 {
    let mut d = Digest::default();
    for i in 0..c.len() {
        let xy = u64::from(c.x[i] as u32) | u64::from(c.y[i] as u32) << 32;
        let returns = c.return_number[i] | (c.number_of_returns[i] << 4);
        d.word(xy);
        d.word(
            u64::from(c.z[i] as u32)
                | u64::from(returns) << 32
                | u64::from(c.scanner_channel[i] << 4) << 40
                | u64::from(c.classification[i]) << 48,
        );
    }
    d.finish()
}

/// The point records of an uncompressed LAS 1.4 file of point format 6, as
/// written by LAStools `las2las`: the reference the decoders are checked
/// against.
pub fn las_records(path: &str) -> Result<Vec<u8>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if data.len() < 375 || &data[0..4] != b"LASF" || (data[24], data[25]) != (1, 4) {
        return Err(format!("{path}: not a LAS 1.4 file"));
    }
    let offset = u32_at(&data, 96) as usize;
    let format = data[104];
    let len = usize::from(u16_at(&data, 105));
    let points = usize::try_from(u64_at(&data, 247)).map_err(|e| e.to_string())?;
    if format != 6 || len != FORMAT6_LEN {
        return Err(format!(
            "{path}: point format {format} of {len} bytes, not 6 of 30"
        ));
    }
    let end = offset + points * len;
    if data.len() < end {
        return Err(format!("{path}: shorter than its {points} points"));
    }
    Ok(data[offset..end].to_vec())
}

/// Points per piece of work in the parallel loops that are not per chunk.
pub const PIECE: usize = 1 << 16;

/// Record layout of lasR for a file of point format 6 (`LASio.cpp`,
/// `PointSchema.cpp`): an internal flag byte, X, Y, Z as `i32`, intensity,
/// return number, number of returns, classification, user data, point
/// source, scan angle as `f32`, scanner channel, GPS time, one byte of bits.
pub const LASR6_LEN: usize = 35;
pub const LASR_X: usize = 1;
pub const LASR_Y: usize = 5;
pub const LASR_Z: usize = 9;
pub const LASR_CLASSIFICATION: usize = 17;

/// The points of `c` as records in lasR's layout for format 6.
pub fn lasr_records(c: &Columns) -> Vec<u8> {
    let mut out = vec![0u8; c.len() * LASR6_LEN];
    let (records, _) = out.as_chunks_mut::<LASR6_LEN>();
    for (i, r) in records.iter_mut().enumerate() {
        r[1..5].copy_from_slice(&c.x[i].to_le_bytes());
        r[5..9].copy_from_slice(&c.y[i].to_le_bytes());
        r[9..13].copy_from_slice(&c.z[i].to_le_bytes());
        r[13..15].copy_from_slice(&c.intensity[i].to_le_bytes());
        r[15] = c.return_number[i];
        r[16] = c.number_of_returns[i];
        r[17] = c.classification[i];
        r[18] = c.user_data[i];
        r[19..21].copy_from_slice(&c.point_source_id[i].to_le_bytes());
        r[21..25].copy_from_slice(&(f32::from(c.scan_angle[i]) * 0.006).to_le_bytes());
        r[25] = c.scanner_channel[i];
        r[26..34].copy_from_slice(&c.gps_time[i].to_le_bytes());
        r[34] = c.flags[i];
    }
    out
}

/// Sums of X, Y, Z as stored integers and counts per classification: equal
/// for two decodings of the same points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checksum {
    pub points: u64,
    pub sum_x: i128,
    pub sum_y: i128,
    pub sum_z: i128,
    pub classes: [u64; 256],
}

impl Checksum {
    fn new() -> Self {
        Self {
            points: 0,
            sum_x: 0,
            sum_y: 0,
            sum_z: 0,
            classes: [0; 256],
        }
    }

    fn add(&mut self, x: i32, y: i32, z: i32, class: u8) {
        self.points += 1;
        self.sum_x += i128::from(x);
        self.sum_y += i128::from(y);
        self.sum_z += i128::from(z);
        self.classes[usize::from(class)] += 1;
    }

    /// Of LAS records of format 6 or 7 (`len` 30 or 36).
    pub fn of_records(records: &[u8], len: usize) -> Self {
        let mut sum = Self::new();
        for r in records.chunks_exact(len) {
            let at = |o: usize| i32::from_le_bytes(r[o..o + 4].try_into().unwrap());
            sum.add(at(0), at(4), at(8), r[16]);
        }
        sum
    }

    pub fn of_columns(c: &Columns) -> Self {
        let mut sum = Self::new();
        for i in 0..c.len() {
            sum.add(c.x[i], c.y[i], c.z[i], c.classification[i]);
        }
        sum
    }
}

impl std::fmt::Display for Checksum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let classes: Vec<String> = (0..256)
            .filter(|&c| self.classes[c] > 0)
            .map(|c| format!("{c}:{}", self.classes[c]))
            .collect();
        write!(
            f,
            "points={} sum_x={} sum_y={} sum_z={} classes={}",
            self.points,
            self.sum_x,
            self.sum_y,
            self.sum_z,
            classes.join(",")
        )
    }
}

/// The runs of one measurement, in seconds: wall time, time on a CPU of all
/// the threads of the process, and time they waited for a CPU while
/// runnable (the share of the machine that other processes took).
#[derive(Default)]
pub struct Timing {
    pub wall: Vec<f64>,
    pub cpu: Vec<f64>,
    pub wait: Vec<f64>,
    /// Untimed runs before the timed ones.
    pub untimed: usize,
    /// Runs, untimed and timed, whose result was checked.
    pub checked: usize,
}

/// The median of `v`.
pub fn median(v: &[f64]) -> f64 {
    let mut t = v.to_vec();
    t.sort_by(f64::total_cmp);
    let n = t.len();
    if n % 2 == 1 {
        t[n / 2]
    } else {
        (t[n / 2 - 1] + t[n / 2]) / 2.0
    }
}

impl Timing {
    pub fn median(&self) -> f64 {
        median(&self.wall)
    }

    pub fn best(&self) -> f64 {
        self.wall.iter().copied().fold(f64::INFINITY, f64::min)
    }
}

/// Time on a CPU and time waiting for one, summed over the threads of this
/// process, from the scheduler statistics of Linux. The threads of a rayon
/// pool live as long as the pool, so the difference of two readings covers
/// all the work done between them.
pub fn sched_times() -> (f64, f64) {
    let (mut on_cpu, mut waiting) = (0u64, 0u64);
    if let Ok(tasks) = std::fs::read_dir("/proc/self/task") {
        for task in tasks.flatten() {
            if let Ok(stat) = std::fs::read_to_string(task.path().join("schedstat")) {
                let mut fields = stat
                    .split_whitespace()
                    .map(|f| f.parse::<u64>().unwrap_or(0));
                on_cpu += fields.next().unwrap_or(0);
                waiting += fields.next().unwrap_or(0);
            }
        }
    }
    (on_cpu as f64 * 1e-9, waiting as f64 * 1e-9)
}

/// One variant of a measurement: `prepare` and `check` run, untimed, before
/// and after every run of `run`, untimed or timed. `check` panics when the
/// run gave a wrong result.
pub struct Variant<'a> {
    pub name: String,
    pub prepare: Box<dyn FnMut() + 'a>,
    pub run: Box<dyn FnMut() + 'a>,
    pub check: Option<Box<dyn FnMut() + 'a>>,
}

impl<'a> Variant<'a> {
    pub fn new(name: impl Into<String>, run: impl FnMut() + 'a) -> Self {
        Self {
            name: name.into(),
            prepare: Box::new(|| {}),
            run: Box::new(run),
            check: None,
        }
    }

    pub fn prepare(mut self, prepare: impl FnMut() + 'a) -> Self {
        self.prepare = Box::new(prepare);
        self
    }

    pub fn check(mut self, check: impl FnMut() + 'a) -> Self {
        self.check = Some(Box::new(check));
        self
    }
}

/// Runs `f` once untimed, then `reps` times timed.
pub fn measure(reps: usize, f: impl FnMut()) -> Timing {
    measure_variants(1, reps, &mut [Variant::new("", f)]).remove(0)
}

/// Runs each variant `warmup` times untimed, then `reps` rounds in which
/// each runs once, timed. Interleaving spreads a change of the load of the
/// machine over all the variants compared. Every run, untimed or timed, is
/// prepared and checked.
pub fn measure_variants(warmup: usize, reps: usize, variants: &mut [Variant<'_>]) -> Vec<Timing> {
    let mut timings: Vec<Timing> = variants
        .iter()
        .map(|_| Timing {
            untimed: warmup,
            ..Timing::default()
        })
        .collect();
    for round in 0..warmup + reps {
        for (v, timing) in variants.iter_mut().zip(&mut timings) {
            (v.prepare)();
            let (cpu0, wait0) = sched_times();
            let start = Instant::now();
            (v.run)();
            let wall = start.elapsed().as_secs_f64();
            let (cpu1, wait1) = sched_times();
            if let Some(check) = v.check.as_mut() {
                check();
                timing.checked += 1;
            }
            if round >= warmup {
                timing.wall.push(wall);
                timing.cpu.push(cpu1 - cpu0);
                timing.wait.push(wait1 - wait0);
            }
        }
    }
    timings
}

/// Prints, for each pair of variants, the median over the rounds of the
/// time of the first over the time of the second in the same round, with
/// the lowest and highest.
pub fn report_ratios(names: &[&str], timings: &[Timing], pairs: &[(usize, usize)], threads: usize) {
    for &(a, b) in pairs {
        let ratios: Vec<f64> = (timings[a].wall.iter())
            .zip(&timings[b].wall)
            .map(|(x, y)| x / y)
            .collect();
        if ratios.is_empty() {
            continue;
        }
        let (low, high) = ratios
            .iter()
            .fold((f64::INFINITY, 0f64), |(l, h), &r| (l.min(r), h.max(r)));
        let rounds: Vec<String> = ratios.iter().map(|r| format!("{r:.4}")).collect();
        println!(
            "RATIO {}/{} threads={threads} median={:.3} min={low:.3} max={high:.3} rounds=[{}]",
            names[a],
            names[b],
            median(&ratios),
            rounds.join(" ")
        );
    }
}

/// Prints one result line: wall time (median and best) and rate, median CPU
/// time and rate per CPU second, median wait, and the wall time of each run.
pub fn report(name: &str, threads: usize, points: usize, t: &Timing) {
    let rate = |s: f64| points as f64 / s / 1e6;
    let runs: Vec<String> = t.wall.iter().map(|s| format!("{s:.4}")).collect();
    let cpu = median(&t.cpu);
    println!(
        "RESULT {name} threads={threads} median_s={:.4} best_s={:.4} \
         median_mpts={:.2} best_mpts={:.2} cpu_s={cpu:.4} cpu_mpts={:.2} \
         wait_s={:.4} untimed={} checked={} runs=[{}]",
        t.median(),
        t.best(),
        rate(t.median()),
        rate(t.best()),
        rate(cpu),
        median(&t.wait),
        t.untimed,
        t.checked,
        runs.join(" ")
    );
}

/// Command-line arguments: positional ones and `--key value` pairs.
pub struct Args {
    pub positional: Vec<String>,
    pub options: Vec<(String, String)>,
}

impl Args {
    pub fn parse() -> Self {
        let mut positional = Vec::new();
        let mut options = Vec::new();
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            if let Some(key) = arg.strip_prefix("--") {
                let value = args
                    .next()
                    .unwrap_or_else(|| panic!("--{key} needs a value"));
                options.push((key.to_string(), value));
            } else {
                positional.push(arg);
            }
        }
        Self {
            positional,
            options,
        }
    }

    pub fn get(&self, key: &str, default: &str) -> String {
        self.options
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map_or_else(|| default.to_string(), |(_, v)| v.clone())
    }

    pub fn number(&self, key: &str, default: usize) -> usize {
        let value = self.get(key, &default.to_string());
        value
            .parse()
            .unwrap_or_else(|_| panic!("--{key}: not a number: {value}"))
    }
}

/// A rayon pool of `threads` threads.
pub fn pool(threads: usize) -> rayon::ThreadPool {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .expect("cannot build the thread pool")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records with every byte varied, from a simple generator.
    fn records(n: usize, len: usize) -> Vec<u8> {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        (0..n * len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect()
    }

    #[test]
    fn the_digest_does_not_depend_on_the_cut() {
        let r = records(1001, FORMAT6_LEN);
        let mut d = Digest::default();
        for piece in r.chunks(4000) {
            d.update(piece);
        }
        assert_eq!(d.finish(), records_digest(&r));
        let mut changed = r.clone();
        changed[12345] ^= 1;
        assert_ne!(records_digest(&changed), records_digest(&r));
    }

    #[test]
    fn columns_pack_back_into_their_records() {
        for (rgb, len) in [(false, FORMAT6_LEN), (true, FORMAT7_LEN)] {
            let r = records(PIECE + 1234, len);
            let mut c = Columns::zeroed(PIECE + 1234, rgb);
            unpack_parallel(&r, rgb, c.as_mut());
            assert_eq!(columns_digest(&c), records_digest(&r));
            c.gps_time[PIECE + 7] = f64::from_bits(c.gps_time[PIECE + 7].to_bits() ^ 1);
            assert_ne!(columns_digest(&c), records_digest(&r));
        }
    }

    #[test]
    fn pruned_columns_hold_the_decoded_fields() {
        let r = records(5000, FORMAT6_LEN);
        let mut full = Columns::zeroed(5000, false);
        unpack(&r, false, full.as_mut());
        let mut pruned = Columns::zeroed_pruned(5000);
        unpack_pruned(&r, pruned.as_mut());
        assert_eq!(columns_decoded_digest(&full), decoded_digest(&r));
        assert_eq!(columns_decoded_digest(&pruned), decoded_digest(&r));
        assert!(pruned.intensity.is_empty() && pruned.gps_time.is_empty());
        let mut changed = r.clone();
        changed[30 * 17 + 16] ^= 4;
        assert_ne!(decoded_digest(&changed), decoded_digest(&r));
        changed = r.clone();
        changed[30 * 17 + 12] ^= 4;
        assert_eq!(decoded_digest(&changed), decoded_digest(&r));
    }
}
