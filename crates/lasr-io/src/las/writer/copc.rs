//! What the COPC writer ([`crate::copc::CopcWriter`]) takes from that of LAS:
//! a plan whose first record is the COPC info record, point records on their
//! own, chunks of any number of points, and a file whose first extended
//! record is made once the points are written.

use std::fmt;
use std::io::{Seek, SeekFrom, Write};
use std::ops::Range;
use std::sync::Arc;

use ::laz::record::{LayeredPointRecordCompressor, RecordCompressor};
use lasr_core::cloud::{GpsTimeType, PointCloud};
use lasr_core::record::Record;

use super::{Error, LasContent, LasOptions, LasPlan, LasWriter, Plan, Stats};
use crate::las::header::HEADER_SIZE_14;

/// The most points and the most bytes of a chunk that an entry of a COPC
/// hierarchy describes, in 32 bits with a sign (IO-69).
const MOST: u64 = i32::MAX as u64;

/// The bytes of the header of a variable-length record.
const VLR_HEADER: u64 = 54;
/// Where the GPS time of a record of formats 6 to 8 is.
const GPS_TIME: Range<usize> = 22..30;

/// The options of a COPC file (IO-69): LAS 1.4, compressed, and of formats 6
/// to 8, those that a `pdrf` of 0 to 3 is promoted to (OQ-381).
fn promoted(options: &LasOptions) -> Result<LasOptions, String> {
    if let Some(v) = options.version.filter(|&v| v != 4) {
        return Err(format!(
            "a COPC file is LAS 1.4, and version {v} was asked for: leave the version out"
        ));
    }
    if !options.compressed {
        return Err("a COPC file is compressed, and was to be written without compression".into());
    }
    Ok(LasOptions {
        version: Some(4),
        pdrf: options.pdrf.map(|id| match id {
            0 | 1 => 6,
            2 | 3 => 7,
            // Formats with wave packets are refused as for a LAZ file.
            other => other,
        }),
        compressed: true,
    })
}

impl LasPlan {
    /// The plan of a COPC file, whose first record is `info`, of a payload
    /// that [`LasWriter::fill_first_record`] writes in the end.
    pub(crate) fn of_copc(
        options: &LasOptions,
        content: &LasContent<'_>,
        info: Record,
    ) -> Result<Self, Error> {
        let content = LasContent {
            // Formats 6 to 8 alone are chosen from.
            extended_source: true,
            ..content.clone()
        };
        let plan = || -> Result<Plan, String> {
            let mut plan = Self::plan(&promoted(options)?, &content)?;
            let size = VLR_HEADER + info.payload.len();
            plan.offset_to_point_data = u32::try_from(size)
                .ok()
                .and_then(|n| plan.offset_to_point_data.checked_add(n))
                .ok_or("its variable-length records take more than 4 GiB")?;
            plan.vlrs.insert(0, info);
            plan.copc = true;
            Ok(plan)
        };
        plan()
            .map(|p| Self(Arc::new(p)))
            .map_err(|reason| Error::LasNotWritten {
                location: content.location.to_string(),
                reason,
            })
    }

    /// The records of points of a cloud, as [`encode_timed`](Self::encode_timed)
    /// packs them, of any number of points.
    pub(crate) fn pack(
        &self,
        cloud: &PointCloud,
        points: Range<usize>,
        times: Option<GpsTimeType>,
    ) -> Result<Vec<u8>, Error> {
        self.0.records(cloud, points, times)
    }

    /// Starts a chunk of any number of points, of formats 6 to 8.
    pub(crate) fn chunk(&self) -> Result<ChunkEncoder, Error> {
        let plan = &self.0;
        let Some(codec) = plan.codec.as_ref().filter(|_| plan.format.is_extended()) else {
            return Err(plan.failed("it is not a COPC file".into()));
        };
        let compressor = codec.layers().map_err(|e| plan.failed(e))?;
        Ok(ChunkEncoder {
            plan: Arc::clone(plan),
            compressor,
            stats: Stats::default(),
            gps_time: None,
        })
    }

    /// The most memory that a chunk of `points` points takes until its end.
    pub(crate) fn chunk_memory(&self, points: usize) -> u64 {
        let plan = &self.0;
        plan.compression_memory((points as u64).saturating_mul(plan.record_length.into()))
    }

    /// An error of the file.
    pub(crate) fn failed(&self, reason: String) -> Error {
        self.0.failed(reason)
    }

    /// The coordinates `[xmin, ymin, zmin, xmax, ymax, zmax]` of the smallest
    /// and largest stored values of a chunk.
    pub(crate) fn bounds_of(&self, extent: &[(i32, i32); 3]) -> [f64; 6] {
        self.0.bounds(&Stats {
            extent: extent.map(Some),
            ..Stats::default()
        })
    }
}

/// A chunk that is being compressed. It holds the compressed bytes and the
/// models of the codec.
pub(crate) struct ChunkEncoder {
    plan: Arc<Plan>,
    compressor: LayeredPointRecordCompressor<'static, Vec<u8>>,
    stats: Stats,
    gps_time: Option<(f64, f64)>,
}

impl fmt::Debug for ChunkEncoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChunkEncoder")
            .field("points", &self.stats.points)
            .finish_non_exhaustive()
    }
}

impl ChunkEncoder {
    /// Adds whole records.
    pub(crate) fn add(&mut self, records: &[u8]) -> Result<(), Error> {
        let len = usize::from(self.plan.record_length);
        if !records.len().is_multiple_of(len) {
            return Err(self.plan.failed(format!(
                "{} bytes are not a whole number of records of {len}",
                records.len()
            )));
        }
        let points = self.stats.points + (records.len() / len) as u64;
        if points > MOST {
            return Err(self.plan.failed(format!(
                "a node of its octree would hold {points} points, and COPC counts at most {MOST}: \
                 allow a greater depth or fewer points in a chunk"
            )));
        }
        for r in records.chunks_exact(len) {
            self.stats.by_return[usize::from(r[14] & 0x0F)] += 1;
            for (axis, extent) in self.stats.extent.iter_mut().enumerate() {
                let at = 4 * axis;
                let v = i32::from_le_bytes([r[at], r[at + 1], r[at + 2], r[at + 3]]);
                *extent = Some(extent.map_or((v, v), |(l, h)| (l.min(v), h.max(v))));
            }
            let mut time = [0; 8];
            time.copy_from_slice(&r[GPS_TIME]);
            let t = f64::from_le_bytes(time);
            // 0 is a point without a time.
            if !t.is_nan() && t != 0.0 {
                let range = self.gps_time.get_or_insert((t, t));
                *range = (range.0.min(t), range.1.max(t));
            }
        }
        self.stats.points = points;
        self.compressor
            .compress_many(records)
            .map_err(|e| self.plan.failed(e.to_string()))
    }

    /// Ends the chunk.
    pub(crate) fn end(mut self) -> Result<EncodedChunk, Error> {
        let extent = match self.stats.extent {
            [Some(x), Some(y), Some(z)] => [x, y, z],
            _ => return Err(self.plan.failed("a node was given without a point".into())),
        };
        self.compressor
            .done()
            .map_err(|e| self.plan.failed(e.to_string()))?;
        let mut bytes = self.compressor.into_inner();
        if bytes.len() as u64 > MOST {
            return Err(self.plan.failed(format!(
                "a node of its octree takes {} bytes, and COPC describes at most {MOST}: allow a \
                 greater depth or fewer points in a chunk",
                bytes.len()
            )));
        }
        // It waits for those before it: what it takes is what it holds.
        bytes.shrink_to_fit();
        Ok(EncodedChunk {
            plan: self.plan,
            stats: self.stats,
            extent,
            gps_time: self.gps_time,
            bytes,
        })
    }
}

/// A chunk as the file holds it.
#[derive(Clone, Debug)]
pub(crate) struct EncodedChunk {
    plan: Arc<Plan>,
    stats: Stats,
    /// The smallest and largest stored X, Y and Z.
    pub(crate) extent: [(i32, i32); 3],
    /// The smallest and largest GPS time that is a number and not 0, as lasR
    /// gives them (`COPCwriter.h`): some points without a time do not make a
    /// range begin in 1980.
    pub(crate) gps_time: Option<(f64, f64)>,
    bytes: Vec<u8>,
}

impl EncodedChunk {
    pub(crate) fn points(&self) -> u64 {
        self.stats.points
    }

    pub(crate) fn held(&self) -> usize {
        self.bytes.capacity()
    }
}

impl<W: Write + Seek> LasWriter<W> {
    /// [`create`](Self::create), of the plan of a COPC file.
    pub(crate) fn create_copc(plan: &LasPlan, out: W) -> Result<Self, Error> {
        Self::start_at(plan, out)
    }

    /// Writes a chunk after those before it and gives its place in the file.
    pub(crate) fn append(&mut self, chunk: &EncodedChunk) -> Result<Range<u64>, Error> {
        let plan = Arc::clone(&self.plan);
        if !Arc::ptr_eq(&chunk.plan, &plan) {
            return Err(plan.failed("the points were encoded for another file".into()));
        }
        // After a write that failed the output ends anywhere.
        if self.failed {
            return Err(plan.failed("some of its points could not be written".into()));
        }
        let start = self.at;
        self.failed = true;
        self.put(&chunk.bytes).map_err(|e| plan.io(e))?;
        self.failed = false;
        // Both at most `MOST`.
        self.chunks
            .push((chunk.stats.points as u32, chunk.bytes.len() as u32));
        self.stats.add(&chunk.stats);
        Ok(start..self.at)
    }

    /// Where the next byte goes.
    pub(crate) fn position(&self) -> u64 {
        self.at
    }

    /// The memory that the list of chunks takes.
    pub(crate) fn held(&self) -> usize {
        self.chunks.capacity() * size_of::<(u32, u32)>()
    }

    /// Makes the file one that cannot be finished.
    pub(crate) fn fail(&mut self) {
        self.failed = true;
    }

    /// Writes the payload of the first variable-length record again.
    pub(crate) fn fill_first_record(&mut self, payload: &[u8]) -> Result<(), Error> {
        let plan = Arc::clone(&self.plan);
        let at = u64::from(HEADER_SIZE_14) + VLR_HEADER;
        self.out
            .seek(SeekFrom::Start(at))
            .and_then(|_| self.out.write_all(payload))
            .and_then(|()| self.out.seek(SeekFrom::Start(self.at)))
            .map(|_| ())
            .map_err(|e| plan.io(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::location::Location;
    use lasr_core::attribute::Scaling;
    use lasr_core::cloud::Header;
    use lasr_core::schema::Schema;

    /// A node counts as many points as an entry of the hierarchy, and no
    /// more.
    #[test]
    fn a_node_of_more_points_than_31_bits_count() {
        let s = Scaling::new(0.01, 0.0).unwrap();
        let schema = Schema::new(s, s, s);
        let content = LasContent {
            location: &Location::Local("big.copc.laz".into()),
            schema: &schema,
            crs: None,
            header: &Header::default(),
            source: None,
            extended_source: false,
            single_source: true,
            timed_sources: &[],
            most_points: None,
            changed: &[],
        };
        let options = LasOptions {
            compressed: true,
            ..LasOptions::default()
        };
        let info = Record::new("copc", 1, false, vec![0; 160]);
        let plan = LasPlan::of_copc(&options, &content, info).unwrap();
        let records = plan.pack(&PointCloud::new(schema, 3), 0..3, None).unwrap();
        for (before, sound) in [(MOST - 3, true), (MOST - 2, false)] {
            let mut chunk = plan.chunk().unwrap();
            // As if they had been added.
            chunk.stats.points = before;
            match chunk.add(&records) {
                Ok(()) => assert!(sound && chunk.end().unwrap().points() == MOST),
                Err(e) => assert!(!sound && e.to_string().contains("2147483648 points"), "{e}"),
            }
        }
    }
}
