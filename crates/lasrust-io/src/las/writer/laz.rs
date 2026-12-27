//! Compressing runs of points into LAZ chunks (IO-31), with the record
//! compressors of the `laz` crate (Apache-2.0): each run is one chunk of the
//! file, compressed on the thread of the caller from its own records, so that
//! its bytes depend on nothing else.
//!
//! The items are those LASzip writes for the point format and the extra
//! bytes, in its order and in the versions `laz` calls its default: 2 for
//! formats 0 to 3, 3 for formats 6 to 8. The writer writes no wave packets,
//! whose item `laz` labels with a version that LASzip refuses (D47, V76).

use ::laz::laszip::{ChunkTable, ChunkTableEntry};
use ::laz::record::{
    LayeredPointRecordCompressor, RecordCompressor, SequentialPointRecordCompressor,
};
use ::laz::{LazVlr, LazVlrBuilder};

use super::super::format::PointFormat;

/// What a LAZ file is compressed with.
#[derive(Clone, Debug)]
pub(super) struct Codec {
    vlr: LazVlr,
    layered: bool,
}

impl Codec {
    /// The codec of records of `format` with `extra` extra bytes, in chunks
    /// of variable size.
    pub(super) fn new(format: PointFormat, extra: u16) -> Result<Self, String> {
        let vlr = LazVlrBuilder::default()
            .with_point_format(format.id(), extra)
            .map_err(|e| e.to_string())?
            .with_variable_chunk_size()
            .build();
        Ok(Self {
            vlr,
            layered: format.is_extended(),
        })
    }

    /// The payload of the LASzip record.
    pub(super) fn record(&self) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.vlr.write_to(&mut out)?;
        Ok(out)
    }

    /// One chunk of the points of `records`.
    pub(super) fn compress(&self, records: &[u8]) -> Result<Vec<u8>, String> {
        let mut compressor: Box<dyn RecordCompressor<Vec<u8>>> = if self.layered {
            Box::new(LayeredPointRecordCompressor::new(Vec::new()))
        } else {
            Box::new(SequentialPointRecordCompressor::new(Vec::new()))
        };
        compressor
            .set_fields_from(self.vlr.items())
            .map_err(|e| e.to_string())?;
        compressor
            .compress_many(records)
            .and_then(|()| compressor.done())
            .map_err(|e| e.to_string())?;
        Ok(compressor.box_into_inner())
    }

    /// What compresses points of formats 6 to 8 into one chunk, record after
    /// record.
    pub(super) fn layers(&self) -> Result<LayeredPointRecordCompressor<'static, Vec<u8>>, String> {
        let mut compressor = LayeredPointRecordCompressor::new(Vec::new());
        compressor
            .set_fields_from(self.vlr.items())
            .map_err(|e| e.to_string())?;
        Ok(compressor)
    }

    /// The chunk table of chunks of these points and bytes.
    pub(super) fn table(&self, chunks: &[(u32, u32)]) -> std::io::Result<Vec<u8>> {
        let mut table = ChunkTable::with_capacity(chunks.len());
        for &(points, bytes) in chunks {
            table.push(ChunkTableEntry {
                point_count: u64::from(points),
                byte_count: u64::from(bytes),
            });
        }
        let mut out = Vec::new();
        table.write_to(&mut out, &self.vlr)?;
        Ok(out)
    }
}
