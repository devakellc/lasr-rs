//! Reading GeoTIFF files (IO-59): the cells of one band, by window.
//!
//! What is read: strips and tiles; the bands of a cell side by side
//! (`PlanarConfiguration` 1) and each band apart (2); both byte orders; classic
//! TIFF and BigTIFF; uncompressed, Deflate, LZW and ZSTD; the predictors 1
//! (none), 2 (differences) and 3 (floating point); and the sample types that
//! GDAL writes for real numbers: signed and unsigned integers of 8, 16, 32 and
//! 64 bits, floats of 32 and 64. Anything else is refused when the file is
//! opened ([`Error::UnsupportedRaster`]), with a message that names it. Only the
//! first image of a file is read: the others are overviews or masks.
//!
//! Nothing is believed that a file says of a length. A directory has at most
//! 65,535 tags, and of the tags that are read each has a most of values. The
//! tables of the strips or tiles stay in the file, and are read in pieces, for
//! those that a window meets. A strip or a tile is unpacked into the bytes that
//! its shape gives, never more, and only when that is within what the
//! source allows ([`ByteSource::max_unit_bytes`], EN-42) and when as many bytes
//! can come out of the ones in the file at all.

mod beside;
mod block;
mod directory;
mod store;

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use lasrust_core::crs::{
    Crs, GEO_ASCII_PARAMS, GEO_DOUBLE_PARAMS, GEOKEY_DIRECTORY, GeoKeyDirectory, LASF_PROJECTION,
};
use lasrust_core::raster::NODATA;
use lasrust_core::record::{Payload, Record};

pub use self::beside::aux_xml_crs;

use self::block::{Block, Codec, NoData, Sample};
use self::directory::{Entry, File};
use self::store::{Claim, ENTRY, Hand, Outcome, Store, Task};
use crate::error::Error;
use crate::location::Location;
use crate::source::{ByteSource, ByteSources};
use crate::warning::{Warning, WarningKind};

/// The most columns and rows, as for a raster that is written.
const MOST: u64 = i32::MAX as u64;
/// The most values of a tag of the GeoTIFF keys, a 16-bit number in them.
const MAX_KEY_VALUES: u64 = u16::MAX as u64;
/// The most bytes of the text of the no-data value.
const MAX_NODATA_TEXT: u64 = 256;
/// The places of so many strips or tiles are read at once.
const PAGE: u64 = 4096;
/// Rows of an uncompressed strip or tile are read in pieces of so many bytes,
const PIECE: u64 = 1 << 20;
/// and with what lies between them in the file, when it is not longer.
const GAP: u64 = 64 << 10;
/// Of a remote file, strips and tiles are asked for together up to so many bytes,
/// or one that is longer.
const TOGETHER: u64 = 16 << 20;
/// What this and the scheduler note of a range, at most.
const OF_RANGE: u64 = 1 << 10;

const RASTER_TYPE: u16 = 1025;
const PIXEL_IS_POINT: u16 = 2;

/// Where the cells of a raster lie: rows run south and columns east from the
/// north-west corner of the first cell. The cells need not be square, nor lie
/// on multiples of their size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// The west edge of the first column.
    pub xmin: f64,
    /// The north edge of the first row.
    pub ymax: f64,
    /// The width of a cell, more than 0.
    pub width: f64,
    /// The height of a cell, more than 0.
    pub height: f64,
}

/// A GeoTIFF file that is read. Several threads may read windows of it at once.
pub struct GeoTiff {
    file: File,
    ncols: u32,
    nrows: u32,
    bands: u32,
    sample: Sample,
    codec: Codec,
    predictor: u8,
    no_data: Option<NoData>,
    placement: Placement,
    crs: Option<Crs>,
    warnings: Vec<Warning>,
    blocks: Blocks,
    store: Store,
}

/// The strips or tiles of an image.
#[derive(Clone, Copy, Debug)]
struct Blocks {
    tiled: bool,
    /// Columns and rows of a block; for strips, those of the image and
    /// `RowsPerStrip`, within the image.
    width: u32,
    height: u32,
    /// How many lie side by side.
    across: u64,
    /// How many hold a band, or all of them when these are side by side.
    of_plane: u64,
    /// The samples of a cell that a block holds.
    samples: u32,
    offsets: Entry,
    lengths: Entry,
}

impl fmt::Debug for GeoTiff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeoTiff")
            .field("location", &self.file.location())
            .field("ncols", &self.ncols)
            .field("nrows", &self.nrows)
            .field("bands", &self.bands)
            .field("sample", &self.sample)
            .field("codec", &self.codec)
            .field("predictor", &self.predictor)
            .field("no_data", &self.no_data)
            .field("placement", &self.placement)
            .field("blocks", &self.blocks)
            .finish_non_exhaustive()
    }
}

impl GeoTiff {
    /// [`open`](Self::open) for the raster at `location`, which looks for its CRS
    /// beside it too, in the file `.aux.xml` where [`GeoTiffPlan`] puts one that
    /// GeoTIFF keys cannot hold (IO-56): only when the raster has no keys, and
    /// only for a local one. Of a remote raster without keys nothing more is
    /// asked, and a warning says so. Such a file that is damaged, or that cannot
    /// be read, gives a warning and no CRS, and never an error.
    ///
    /// [`GeoTiffPlan`]: super::GeoTiffPlan
    ///
    /// # Errors
    ///
    /// Those of [`open`](Self::open), and of opening `location`.
    pub fn open_at(sources: &ByteSources, location: &Location) -> Result<Self, Error> {
        let mut out = Self::open(sources.open(location)?)?;
        if out.crs.is_none() {
            match beside::crs(sources, location) {
                Ok(crs) => out.crs = crs,
                Err(reason) => out.warnings.push(Warning {
                    location: location.clone(),
                    kind: WarningKind::CrsNotRead { reason },
                }),
            }
        }
        Ok(out)
    }

    /// Reads what a file says of its raster, and none of its cells. Nothing
    /// beside it is looked at.
    ///
    /// A strip or tile is refused only above [`ByteSource::max_unit_bytes`], 4 GiB
    /// by default, and a [`read`](Self::read) may hold much more than one: some 9
    /// times as much with ZSTD. Who plans a run asks [`memory`](Self::memory),
    /// and [`band_count`](Self::band_count) for the band that it wants, before
    /// any cell is read.
    ///
    /// # Errors
    ///
    /// Those of the source; a file that contradicts itself
    /// ([`Error::InvalidRaster`]) and one in a form that is not read
    /// ([`Error::UnsupportedRaster`]).
    pub fn open(source: Arc<dyn ByteSource>) -> Result<Self, Error> {
        let file = File::open(source)?;
        let side = |id, name: &str| match file.integer(id)? {
            Some(n @ 1..=MOST) => Ok(n as u32),
            Some(n) => Err(file.invalid(format!("its {name} is {n}"))),
            None => Err(file.invalid(format!("it does not say its {name}"))),
        };
        let ncols = side(256, "number of columns")?;
        let nrows = side(257, "number of rows")?;
        let bands = file.integer(277)?.unwrap_or(1);
        if !(1..=u64::from(u16::MAX)).contains(&bands) {
            return Err(file.invalid(format!("it has {bands} bands")));
        }
        let bands = bands as u32;
        // YCbCr, whose cells share samples; every other kind is numbers.
        if file.integer(262)? == Some(6) {
            return Err(file.unsupported("its colours are YCbCr".into()));
        }
        if let Some(order @ 2..) = file.integer(266)? {
            return Err(file.unsupported(format!(
                "its bits are in the order {order} (FillOrder), not from the highest down"
            )));
        }
        let sample = sample(&file, u64::from(bands))?;
        let codec = Codec::of(file.integer(259)?.unwrap_or(1)).map_err(|name| {
            file.unsupported(format!(
                "its compression is {name}, and what is read is uncompressed, Deflate, LZW \
                     and ZSTD"
            ))
        })?;
        // The tag means nothing without a compression that has a predictor.
        let predictor = match file.integer(317)?.unwrap_or(1) {
            _ if codec == Codec::None => 1,
            3 if !sample.is_float() => {
                return Err(file.invalid(format!(
                    "its predictor is that of floating-point numbers, and its samples are {sample}"
                )));
            }
            p @ 1..=3 => p as u8,
            p => return Err(file.unsupported(format!("its predictor is {p}, not 1, 2 or 3"))),
        };
        let blocks = Blocks::of(&file, ncols, nrows, bands)?;
        let keys = keys(&file)?;
        let point = keys.iter().find(|r| r.record_id == GEOKEY_DIRECTORY);
        let point = point
            .and_then(|r| r.payload.bytes())
            .and_then(|b| GeoKeyDirectory::parse(b).ok())
            .is_some_and(|k| k.short(RASTER_TYPE) == Some(PIXEL_IS_POINT));
        let out = Self {
            placement: placement(&file, point)?,
            no_data: no_data(&file)?,
            crs: (!keys.is_empty()).then(|| Crs::from_geokeys(keys)),
            warnings: Vec::new(),
            store: Store::default(),
            file,
            ncols,
            nrows,
            bands,
            sample,
            codec,
            predictor,
            blocks,
        };
        out.check_block()?;
        Ok(out)
    }

    /// The columns of the raster, at least 1.
    pub const fn ncols(&self) -> u32 {
        self.ncols
    }

    /// The rows of the raster, at least 1.
    pub const fn nrows(&self) -> u32 {
        self.nrows
    }

    /// The bands of the raster, at least 1.
    pub const fn band_count(&self) -> u32 {
        self.bands
    }

    /// Where its cells lie, with the half cell of the pixel-is-point
    /// convention (key 1025) taken off.
    pub const fn placement(&self) -> Placement {
        self.placement
    }

    /// The CRS of its GeoTIFF keys, when it has some, else what
    /// [`open_at`](Self::open_at) found beside it.
    pub const fn crs(&self) -> Option<&Crs> {
        self.crs.as_ref()
    }

    /// Why it has no CRS when there may be one beside it: at most one warning.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// Keeps strips and tiles that were unpacked, for the reads that follow and
    /// for those of other threads, up to so many bytes: 0, as after opening, keeps
    /// none. One that several want at once is unpacked once. The ones that were
    /// not used for longest go first, so that a store which is too small for what
    /// is read again and again may be of no use: see
    /// [`store_for`](Self::store_for).
    #[must_use]
    pub fn with_store(mut self, bytes: u64) -> Self {
        self.store = Store::new(self.store_of(bytes));
        self
    }

    /// The [`store_memory`](Self::store_memory) that the file would have
    /// [`with_store`](Self::with_store) of so many bytes.
    pub fn store_of(&self, bytes: u64) -> u64 {
        let b = &self.blocks;
        let block = self.block_bytes(b.height).saturating_add(ENTRY);
        let planes = u64::from(self.bands / b.samples);
        let all = block.saturating_mul(b.of_plane.saturating_mul(planes));
        // Nothing is unpacked in a file that is not compressed.
        let none = self.codec == Codec::None || bytes < block;
        if none { 0 } else { bytes.min(all) }
    }

    /// The most bytes that the store of [`with_store`](Self::with_store) holds,
    /// once for all threads and beside what each [`read`](Self::read) holds
    /// ([`memory`](Self::memory)): what it was given or less, and 0 for a file
    /// that is not compressed or when not one strip or tile has room.
    pub const fn store_memory(&self) -> u64 {
        self.store.most()
    }

    /// The bytes with which a store holds every strip or tile that a window of
    /// so many rows and columns meets, wherever it lies; 0 for a file that is not
    /// compressed.
    ///
    /// For chunks side by side that are read one after the other, each strip or
    /// tile is unpacked once with the rows of a chunk, its buffer included, and the
    /// columns of the whole row of chunks. When several are read at once, some may
    /// be of the next row of chunks already: twice as much is enough then, unless more
    /// are read at once than a row has.
    pub fn store_for(&self, rows: u32, cols: u32) -> u64 {
        if self.codec == Codec::None || rows == 0 || cols == 0 {
            return 0;
        }
        let b = &self.blocks;
        // The first cell may be the last one of its block.
        let met = |cells: u32, size: u32| u64::from((cells - 1).div_ceil(size)) + 1;
        let down = met(rows, b.height).min(b.of_plane / b.across);
        let across = met(cols, b.width).min(b.across);
        let block = self.block_bytes(b.height).saturating_add(ENTRY);
        block.saturating_mul(down.saturating_mul(across))
    }

    /// The rows and columns of a strip or tile, from the north-west corner of
    /// the raster on; the last ones may reach beyond it. Those of a file that is
    /// not compressed can be cut between any rows at no cost: of one longer than
    /// 1 MiB, these are the rows that are read at once.
    pub fn block_shape(&self) -> (u32, u32) {
        let mut rows = self.blocks.height;
        if self.codec == Codec::None {
            let at_once = (PIECE / self.block_bytes(1)).max(1);
            rows = rows.min(u32::try_from(at_once).unwrap_or(u32::MAX));
        }
        (rows, self.blocks.width)
    }

    /// The most bytes that a [`read`](Self::read) holds beside the cells that
    /// it is given, and beside the store ([`store_memory`](Self::store_memory)).
    ///
    /// What a read of a remote file has asked for, with the gaps of merged
    /// requests, and has not unpacked yet comes to it: tens of megabytes where a
    /// window meets many strips. It counts for IO-14, all reads of the run
    /// together, and is in [`SchedulerSettings::reserved_bytes`], which a run takes
    /// off its budget (EN-23). It is not in this number, and must not be added to
    /// it; but the budget has to have that reservation, also when the raster is
    /// the only remote file of the run.
    ///
    /// [`SchedulerSettings::reserved_bytes`]: crate::SchedulerSettings::reserved_bytes
    pub fn memory(&self) -> u64 {
        let mut fixed = 2 * PIECE + 2 * 8 * PAGE;
        if self.is_remote() {
            // What is noted for each range that is asked for.
            fixed += OF_RANGE * PAGE;
        }
        if self.codec == Codec::None {
            return fixed;
        }
        let block = self.block_bytes(self.blocks.height);
        // The bytes in the file, those unpacked, and a row of them.
        let row = block / u64::from(self.blocks.height);
        fixed + Codec::most_stored(block) + block + row + self.codec.memory(block)
    }

    /// The bytes of `rows` rows of a block that is not compressed: below 2^63 for
    /// a file that was opened (`check_block`), and else no less.
    fn block_bytes(&self, rows: u32) -> u64 {
        u64::from(self.blocks.width)
            .saturating_mul(u64::from(self.blocks.samples) * u64::from(self.sample.bytes()))
            .saturating_mul(u64::from(rows))
    }

    fn is_remote(&self) -> bool {
        self.file.location().is_remote()
    }

    /// Whether a block may be unpacked. An uncompressed one is read in pieces, and
    /// has a size at least that a file can have: every place in it is a number.
    fn check_block(&self) -> Result<(), Error> {
        let bytes = self.block_bytes(self.blocks.height);
        if self.codec == Codec::None {
            if bytes <= i64::MAX as u64 {
                return Ok(());
            }
            return Err(self.file.invalid(format!(
                "each of its {} would be longer than 2^63 bytes",
                self.blocks.name(true)
            )));
        }
        let most = self.file.max_unit_bytes().min(isize::MAX as u64);
        if bytes <= most {
            return Ok(());
        }
        Err(self.file.unsupported(format!(
            "each of its {} is {bytes} bytes long when it is unpacked, more than the {most} that \
             are held at most",
            self.blocks.name(true)
        )))
    }

    /// Reads the cells of `rows` and `cols` of the band `band`, counted from 1
    /// as GDAL and `load_raster` do, into `cells`: row by row from the north,
    /// each from the west. Only the strips or tiles that these cells are in are
    /// read. It may wait for a disk or the network (EN-19).
    ///
    /// A [`ByteSource`] must not read cells of the same raster in its own `read`:
    /// with a store, it might wait for itself.
    ///
    /// Nothing is kept from one call to the next without a store
    /// ([`with_store`](Self::with_store)). A window that is read in parts,
    /// to look between them whether the run was cancelled (EN-45), is cut at
    /// multiples of [`block_shape`](Self::block_shape), counted from row 0 and
    /// column 0 of the raster and not of the window: no strip or tile is
    /// unpacked twice then.
    ///
    /// Cells of the no-data value of the file, and those of a strip or tile
    /// that is not in the file, are [`NODATA`]. The others are the nearest `f32`
    /// to what the file holds, also NaN where that is not the no-data
    /// value. Scales and offsets that GDAL keeps for a band are not applied.
    ///
    /// # Errors
    ///
    /// Those of the source; no such band; a strip or a tile that is damaged.
    /// What `cells` holds then is not specified.
    ///
    /// # Panics
    ///
    /// When rows or columns are not in the raster, or `cells` has not a cell for
    /// each.
    pub fn read(
        &self,
        band: u32,
        rows: Range<u32>,
        cols: Range<u32>,
        cells: &mut [f32],
    ) -> Result<(), Error> {
        self.read_parts(band, &[[rows, cols]], cells)
    }

    /// Reads several windows, rows and columns each, as [`read`](Self::read) does one:
    /// `cells` has those of the first, then those of the second, and so on. The strips
    /// and tiles of all are asked for together, so that a remote file with a few cells in
    /// many places does not cost one round trip after another. Windows in the order of
    /// the strips and tiles read their tables once.
    ///
    /// # Errors
    ///
    /// As [`read`](Self::read).
    ///
    /// # Panics
    ///
    /// When rows or columns are not in the raster, or `cells` has not a cell for
    /// each.
    pub fn read_parts(
        &self,
        band: u32,
        windows: &[[Range<u32>; 2]],
        cells: &mut [f32],
    ) -> Result<(), Error> {
        let mut count = Some(0_usize);
        for [rows, cols] in windows {
            assert!(
                rows.start <= rows.end && rows.end <= self.nrows,
                "the rows {rows:?} of {}",
                self.nrows
            );
            assert!(
                cols.start <= cols.end && cols.end <= self.ncols,
                "the columns {cols:?} of {}",
                self.ncols
            );
            let own = rows.len().checked_mul(cols.len());
            count = count.zip(own).and_then(|(all, own)| all.checked_add(own));
        }
        assert_eq!(count, Some(cells.len()));
        if !(1..=self.bands).contains(&band) {
            let s = if self.bands == 1 { "" } else { "s" };
            return Err(self.file.unsupported(format!(
                "it has {} band{s}, and band {band} is asked for",
                self.bands
            )));
        }
        if cells.is_empty() {
            return Ok(());
        }
        let b = &self.blocks;
        // The first block of the band, and the place of its sample in a cell.
        let (first, sample) = if b.samples == self.bands {
            (0, band - 1)
        } else {
            (u64::from(band - 1) * b.of_plane, 0)
        };
        let index = |row: u32, col: u32| first + u64::from(row) * b.across + u64::from(col);
        let met = windows
            .iter()
            .filter(|[rows, cols]| !rows.is_empty() && !cols.is_empty());
        let last = met.clone().map(|[rows, cols]| {
            let [row, col] = [(rows.end - 1) / b.height, (cols.end - 1) / b.width];
            index(row, col)
        });
        let mut places = Places::new(last.max().unwrap_or(first) + 1);
        let mut to = Cells(cells);
        let mut hand = self.store.hand();
        let mut wanted = Wanted::new(&hand);
        let mut room = Block::new(self.codec);
        // Where the cells of a window begin.
        let mut start = 0;
        for [rows, cols] in met {
            let width = cols.len();
            for down in rows.start / b.height..(rows.end - 1) / b.height + 1 {
                let top = down * b.height;
                // The rows of the block that are in the raster, and those asked for.
                let held = b.height.min(self.nrows - top);
                let of_block = rows.start.saturating_sub(top)..(rows.end - top).min(held);
                for across in cols.start / b.width..(cols.end - 1) / b.width + 1 {
                    let left = across * b.width;
                    let of_row = cols.start.saturating_sub(left)..(cols.end - left).min(b.width);
                    let index = index(down, across);
                    let (offset, length) = places.get(self, index)?;
                    let row = (top + of_block.start - rows.start) as usize;
                    let part = Part {
                        index,
                        offset,
                        length,
                        held: if b.tiled { b.height } else { held },
                        first: start + row * width + (left + of_row.start - cols.start) as usize,
                        width,
                        rows: of_block.clone(),
                        cols: of_row,
                        sample,
                    };
                    // No byte of it is in the file.
                    if length == 0 {
                        for row in 0..part.rows.len() {
                            to.row(&part, row).fill(NODATA);
                        }
                        continue;
                    }
                    self.want(part, &mut wanted, &mut room, &mut to)?;
                }
            }
            start += rows.len() * width;
        }
        self.read_wanted(&mut wanted, &mut room, &mut to)?;
        let mut busy = std::mem::take(&mut wanted.busy);
        drop(wanted);
        // Those that other threads were unpacking.
        while let Some((_, outcome)) = busy.first() {
            hand.wait(outcome)?;
            let mut wanted = Wanted::new(&hand);
            for (part, _) in busy {
                self.want(part, &mut wanted, &mut room, &mut to)?;
            }
            self.read_wanted(&mut wanted, &mut room, &mut to)?;
            busy = wanted.busy;
        }
        Ok(())
    }

    /// Takes a part of a block from the store, or notes what is to be read for it,
    /// and reads what was noted when it is enough.
    fn want(
        &self,
        part: Part,
        wanted: &mut Wanted<'_>,
        room: &mut Block,
        to: &mut Cells<'_>,
    ) -> Result<(), Error> {
        let mut task = None;
        if self.store.most() > 0 {
            match wanted.hand.claim(part.index) {
                Claim::Held(bytes) => {
                    self.take_unpacked(&part, &bytes, to);
                    return Ok(());
                }
                Claim::Busy(outcome) => {
                    wanted.busy.push((part, outcome));
                    return Ok(());
                }
                Claim::Mine(mine) => task = Some(mine),
            }
        }
        self.pieces(&part, &mut |piece| {
            if wanted.is_full(self, &piece) {
                self.read_wanted(wanted, room, to)?;
            }
            // Of a compressed block there is one piece.
            wanted.add(piece, task.take());
            Ok(())
        })
    }

    /// The bytes of a cell in a block, and of a row of it.
    fn cell_and_line(&self) -> (u64, u64) {
        let cell = u64::from(self.blocks.samples) * u64::from(self.sample.bytes());
        (cell, u64::from(self.blocks.width) * cell)
    }

    /// The error of a damaged block.
    fn damaged(&self, part: &Part, reason: &str) -> Error {
        let (name, index, offset) = (self.blocks.name(false), part.index, part.offset);
        self.file
            .invalid(format!("its {name} {index}, at byte {offset}: {reason}"))
    }

    /// Gives `each` what is to be read for a part of a block: the block when it is
    /// compressed, else its rows, or the cells of a long one, in pieces.
    fn pieces(
        &self,
        part: &Part,
        each: &mut dyn FnMut(Piece) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (cell, line) = self.cell_and_line();
        let whole = line * u64::from(part.held);
        let length = part.length;
        if part.offset.checked_add(length).is_none() {
            return Err(self.damaged(part, &format!("it is {length} bytes long")));
        }
        if self.codec != Codec::None {
            let most = Codec::most_stored(line * u64::from(self.blocks.height));
            if length > most {
                let reason = format!(
                    "it is {length} bytes long, and {whole} bytes that are compressed take {most} \
                     at most"
                );
                return Err(self.damaged(part, &reason));
            }
            return each(Piece {
                at: part.offset,
                len: length,
                part: part.clone(),
            });
        }
        if length < whole {
            let reason = format!("it is {length} bytes long, and its cells take {whole}");
            return Err(self.damaged(part, &reason));
        }
        // From the first byte of the sample in the first cell of a row to the
        // last of the last one.
        let size = u64::from(self.sample.bytes());
        let taken = |cols: &Range<u32>| (cols.len() as u64 - 1) * cell + size;
        let mut give = |rows: Range<u32>, cols: Range<u32>| {
            each(Piece {
                at: part.offset
                    + u64::from(rows.start) * line
                    + u64::from(cols.start) * cell
                    + u64::from(part.sample) * size,
                len: (rows.len() as u64 - 1) * line + taken(&cols),
                part: Part {
                    first: part.first
                        + (rows.start - part.rows.start) as usize * part.width
                        + (cols.start - part.cols.start) as usize,
                    rows,
                    cols,
                    ..part.clone()
                },
            })
        };
        // Below 2^31 rows and columns each.
        let (rows, cols) = (part.rows.clone(), part.cols.clone());
        let taken = taken(&cols);
        let apart = line - taken > GAP;
        let at_once = if apart { 1 } else { (PIECE / line).max(1) };
        // A row of many bands may be long, and one piece holds a few of its cells
        // then.
        let in_piece = if taken > PIECE {
            (PIECE / cell).max(1)
        } else {
            u64::from(u32::MAX)
        };
        for row in rows.clone().step_by(at_once as usize) {
            let rows = row..rows.end.min(row.saturating_add(at_once as u32));
            for col in cols.clone().step_by(in_piece as usize) {
                let end = cols.end.min(col.saturating_add(in_piece as u32));
                give(rows.clone(), col..end)?;
            }
        }
        Ok(())
    }

    /// Reads what is wanted, all at once, and leaves nothing wanted.
    fn read_wanted(
        &self,
        wanted: &mut Wanted<'_>,
        room: &mut Block,
        to: &mut Cells<'_>,
    ) -> Result<(), Error> {
        wanted.bytes = 0;
        let mut pieces = std::mem::take(&mut wanted.pieces);
        let ranges: Vec<_> = pieces.iter().map(|(p, _)| (p.at, p.len)).collect();
        self.file.read_blocks(&ranges, |i, bytes| {
            let (piece, task) = &mut pieces[i];
            let (part, task) = (&piece.part, task.take());
            let taken = bytes.and_then(|bytes| self.take(part, task.is_some(), &bytes, room, to));
            match (&taken, task) {
                (Ok(()), Some(task)) => self.take_unpacked(part, &task.done(room.take()), to),
                (Err(e), Some(task)) => task.failed(e),
                (_, None) => {}
            }
            taken
        })
    }

    /// Takes the cells of a part from its bytes in the file, or, with `keep`,
    /// leaves the block in `room`, ready for the cells of any window.
    fn take(
        &self,
        part: &Part,
        keep: bool,
        bytes: &[u8],
        room: &mut Block,
        to: &mut Cells<'_>,
    ) -> Result<(), Error> {
        let (_, line) = self.cell_and_line();
        if self.codec == Codec::None {
            // From the first cell on.
            self.take_rows(part, bytes, to);
            return Ok(());
        }
        // All within what `check_block` allows.
        let whole = (line * u64::from(part.held)) as usize;
        let full = (line * u64::from(self.blocks.height)) as usize;
        room.unpack(bytes, whole, full)
            .map_err(|reason| self.damaged(part, &reason))?;
        let rows = if keep {
            0..part.held
        } else {
            part.rows.clone()
        };
        for row in rows {
            let row = row as usize * line as usize..(row as usize + 1) * line as usize;
            let (stride, big) = (self.blocks.samples as usize, self.file.big_endian());
            room.unpredict(row, self.predictor, self.sample, stride, big);
        }
        if !keep {
            self.take_unpacked(part, room.bytes(), to);
        }
        Ok(())
    }

    /// Takes the cells of a part from a block that is unpacked.
    fn take_unpacked(&self, part: &Part, block: &[u8], to: &mut Cells<'_>) {
        let (cell, line) = self.cell_and_line();
        let from = u64::from(part.rows.start) * line
            + u64::from(part.cols.start) * cell
            + u64::from(part.sample) * u64::from(self.sample.bytes());
        self.take_rows(part, &block[from as usize..], to);
    }

    /// Takes the cells of a part from the bytes that start with its first sample.
    fn take_rows(&self, part: &Part, bytes: &[u8], to: &mut Cells<'_>) {
        let (cell, line) = self.cell_and_line();
        let taken = (part.cols.len() - 1) * cell as usize + self.sample.bytes() as usize;
        // The predictor 3 puts the highest byte of a sample first.
        let big = self.predictor == 3 || self.file.big_endian();
        for row in 0..part.rows.len() {
            let bytes = &bytes[row * line as usize..][..taken];
            let to = to.row(part, row);
            self.sample
                .convert(bytes, cell as usize, big, self.no_data, to);
        }
    }
}

/// The cells that a read is given.
struct Cells<'a>(&'a mut [f32]);

impl Cells<'_> {
    /// Those of a row of a part, counted from the first of it.
    fn row(&mut self, part: &Part, row: usize) -> &mut [f32] {
        &mut self.0[part.first + row * part.width..][..part.cols.len()]
    }
}

/// The part of a block that is asked for.
#[derive(Clone)]
struct Part {
    index: u64,
    offset: u64,
    length: u64,
    /// The rows that the block has in the file.
    held: u32,
    /// Rows and columns, in the block.
    rows: Range<u32>,
    cols: Range<u32>,
    sample: u32,
    /// Where the first cell goes, and the cells of a row of its window.
    first: usize,
    width: usize,
}

/// What is read of the file in one go.
struct Piece {
    part: Part,
    at: u64,
    len: u64,
}

/// What is read together: of a remote file, whose ranges the scheduler merges and
/// asks for side by side (IO-10); of another, one piece.
struct Wanted<'s> {
    hand: &'s Hand<'s>,
    /// With the task to hold the block, when there is a store.
    pieces: Vec<(Piece, Option<Task<'s>>)>,
    bytes: u64,
    /// Parts of blocks that other threads unpack.
    busy: Vec<(Part, Arc<Outcome>)>,
}

impl<'s> Wanted<'s> {
    const fn new(hand: &'s Hand<'s>) -> Self {
        Self {
            hand,
            pieces: Vec::new(),
            bytes: 0,
            busy: Vec::new(),
        }
    }

    /// Whether these are read before another piece is added.
    fn is_full(&self, tiff: &GeoTiff, piece: &Piece) -> bool {
        let remote = tiff.is_remote();
        are_enough(self.pieces.len(), self.bytes, piece.len, remote)
    }

    fn add(&mut self, piece: Piece, task: Option<Task<'s>>) {
        self.bytes += piece.len;
        self.pieces.push((piece, task));
    }
}

/// Whether so many pieces, of so many bytes together, are read before one of
/// `next` bytes is added.
const fn are_enough(pieces: usize, bytes: u64, next: u64, remote: bool) -> bool {
    let most = if remote { TOGETHER } else { 0 };
    pieces > 0 && (bytes + next > most || pieces as u64 == PAGE)
}

/// The places of blocks, a page of them held at a time.
struct Places {
    first: u64,
    held: Vec<(u64, u64)>,
    /// None from here on is asked for.
    end: u64,
}

impl Places {
    fn new(end: u64) -> Self {
        Self {
            first: 0,
            held: Vec::new(),
            end,
        }
    }

    /// The offset and the length of a block.
    fn get(&mut self, tiff: &GeoTiff, index: u64) -> Result<(u64, u64), Error> {
        let at = index.wrapping_sub(self.first);
        if at >= self.held.len() as u64 {
            let page = index..(index + PAGE).min(self.end);
            let offsets = tiff.file.integers(&tiff.blocks.offsets, page.clone())?;
            let lengths = tiff.file.integers(&tiff.blocks.lengths, page)?;
            self.held = offsets.into_iter().zip(lengths).collect();
            self.first = index;
            return Ok(self.held[0]);
        }
        Ok(self.held[at as usize])
    }
}

impl Blocks {
    fn of(file: &File, ncols: u32, nrows: u32, bands: u32) -> Result<Self, Error> {
        let tiled = file.entry(322).is_some() || file.entry(323).is_some();
        let (width, height) = if tiled {
            let side = |id, name: &str| match file.integer(id)? {
                Some(n @ 1..=MOST) => Ok(n as u32),
                Some(n) => Err(file.invalid(format!("the {name} of its tiles is {n}"))),
                None => Err(file.invalid(format!("it does not say the {name} of its tiles"))),
            };
            (side(322, "width")?, side(323, "height")?)
        } else {
            // Without the tag, one strip holds the image.
            let rows = file.integer(278)?.unwrap_or(u64::from(nrows));
            if rows == 0 {
                return Err(file.invalid("its strips have 0 rows".into()));
            }
            (ncols, rows.min(u64::from(nrows)) as u32)
        };
        let across = u64::from(ncols.div_ceil(width));
        let of_plane = across * u64::from(nrows.div_ceil(height));
        let samples = match file.integer(284)?.unwrap_or(1) {
            1 => bands,
            2 => 1,
            n => return Err(file.invalid(format!("its planar configuration is {n}, not 1 or 2"))),
        };
        let name = if tiled { "tiles" } else { "strips" };
        let needed = of_plane.saturating_mul(u64::from(bands / samples));
        let table = |id, what: &str| {
            let Some(entry) = file.entry(id) else {
                return Err(file.invalid(format!("it has no list of the {what} of its {name}")));
            };
            if !entry.is_integer() {
                return Err(file.invalid(format!(
                    "the {what} of its {name} are of the type {}",
                    entry.kind
                )));
            }
            if entry.count < needed {
                return Err(file.invalid(format!(
                    "it lists the {what} of {} {name}, and its cells take {needed}",
                    entry.count
                )));
            }
            Ok(entry)
        };
        let (offsets, lengths) = if tiled { (324, 325) } else { (273, 279) };
        Ok(Self {
            tiled,
            width,
            height,
            across,
            of_plane,
            samples,
            offsets: table(offsets, "places")?,
            lengths: table(lengths, "lengths")?,
        })
    }

    fn name(&self, many: bool) -> &'static str {
        match (self.tiled, many) {
            (true, true) => "tiles",
            (true, false) => "tile",
            (false, true) => "strips",
            (false, false) => "strip",
        }
    }
}

/// The type of the samples, one for all bands.
fn sample(file: &File, bands: u64) -> Result<Sample, Error> {
    let same = |id, default: u64, name: &str| {
        let Some(entry) = file.entry(id) else {
            return Ok(default);
        };
        let values = file.integers(&entry, 0..entry.count.min(bands))?;
        let Some(&first) = values.first() else {
            return Err(file.invalid(format!("its tag {id} is empty")));
        };
        match values.iter().find(|&&v| v != first) {
            None => Ok(first),
            Some(other) => Err(file.unsupported(format!(
                "its bands have different {name}, {first} and {other}"
            ))),
        }
    };
    let bits = same(258, 1, "numbers of bits")?;
    let format = same(339, 1, "sample formats")?;
    Sample::of(format, bits).map_err(|what| {
        file.unsupported(format!(
            "its samples are {what}, and what is read is integers of 8, 16, 32 and 64 bits and \
             floating-point numbers of 32 and 64"
        ))
    })
}

fn no_data(file: &File) -> Result<Option<NoData>, Error> {
    let Some(entry) = file.entry(42113) else {
        return Ok(None);
    };
    let text = file.text(&entry, MAX_NODATA_TEXT)?;
    let text = String::from_utf8_lossy(&text);
    let text = text.trim();
    // As GDAL takes it.
    if text.is_empty() {
        return Ok(None);
    }
    NoData::parse(text).map(Some).ok_or_else(|| {
        file.invalid(format!(
            "its no-data value is '{}', which is no number",
            text.escape_debug()
        ))
    })
}

/// The GeoTIFF keys, as the records in which LAS files hold them.
fn keys(file: &File) -> Result<Vec<Record>, Error> {
    let mut out = Vec::new();
    let directory = file.entry(GEOKEY_DIRECTORY);
    let mut user_id = [0; 16];
    user_id[..LASF_PROJECTION.len()].copy_from_slice(LASF_PROJECTION.as_bytes());
    let mut add = |id, bytes| {
        out.push(Record {
            user_id,
            record_id: id,
            description: [0; 32],
            reserved: 0,
            extended: false,
            payload: Payload::Bytes(bytes),
        });
    };
    let few = |entry: Entry| {
        if entry.count <= MAX_KEY_VALUES {
            return Ok(entry);
        }
        Err(file.invalid(format!(
            "its GeoTIFF keys have {} values, more than {MAX_KEY_VALUES}",
            entry.count
        )))
    };
    let Some(directory) = directory else {
        return Ok(out);
    };
    let directory = few(directory)?;
    let words = file.integers(&directory, 0..directory.count)?;
    add(
        GEOKEY_DIRECTORY,
        words
            .iter()
            .flat_map(|&w| (w as u16).to_le_bytes())
            .collect(),
    );
    if let Some(entry) = file.entry(GEO_DOUBLE_PARAMS) {
        let entry = few(entry)?;
        let values = file.doubles(&entry, entry.count)?;
        let bytes = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        add(GEO_DOUBLE_PARAMS, bytes);
    }
    if let Some(entry) = file.entry(GEO_ASCII_PARAMS) {
        add(GEO_ASCII_PARAMS, file.text(&few(entry)?, MAX_KEY_VALUES)?);
    }
    Ok(out)
}

/// Where the cells lie, by the tags and in the arithmetic of GDAL.
fn placement(file: &File, point: bool) -> Result<Placement, Error> {
    let some = |id, n: u64| -> Result<Option<Vec<f64>>, Error> {
        match file.entry(id) {
            Some(entry) if entry.count >= n => file.doubles(&entry, n).map(Some),
            _ => Ok(None),
        }
    };
    let scale = some(33550, 2)?.filter(|s| s[0] != 0.0 && s[1] != 0.0);
    let ties = some(33922, 6)?;
    let [mut xmin, width, mut ymax, height] = if let (Some(scale), Some(tie)) = (scale, &ties) {
        // GDAL takes the height for that of rows that run south, whatever its
        // sign.
        let (width, height) = (scale[0], -scale[1].abs());
        [
            tie[3] - tie[0] * width,
            width,
            tie[4] - tie[1] * height,
            height,
        ]
    } else if let Some(m) = some(34264, 16)? {
        if m[1] != 0.0 || m[4] != 0.0 {
            return Err(file.unsupported("it is rotated or sheared".into()));
        }
        [m[3], m[0], m[7], m[5]]
    } else if ties.is_some() {
        return Err(file.unsupported(
            "it is placed by ground control points, not by the size of its cells".into(),
        ));
    } else {
        return Err(file.unsupported(
            "it does not say where its cells lie; a world file beside it is not read".into(),
        ));
    };
    if width < 0.0 || height > 0.0 {
        return Err(file.unsupported(format!(
            "its {} not run from the {}",
            if width < 0.0 { "columns do" } else { "rows do" },
            if width < 0.0 {
                "west to the east"
            } else {
                "north to the south"
            },
        )));
    }
    if point {
        // The coordinates are those of the middle of a cell.
        xmin -= width * 0.5;
        ymax -= height * 0.5;
    }
    let placement = Placement {
        xmin,
        ymax,
        width,
        height: -height,
    };
    let finite = [xmin, ymax, width, height].iter().all(|v| v.is_finite());
    if !finite || width == 0.0 || height == 0.0 {
        return Err(file.invalid(format!(
            "its first cell lies at {xmin}, {ymax} and is {width} by {} large",
            -height
        )));
    }
    Ok(placement)
}

#[cfg(test)]
mod tests {
    use super::are_enough;

    #[test]
    fn a_remote_file_is_asked_for_16_mib_or_4096_pieces() {
        let most = 16 << 20;
        // One that is longer is read alone.
        assert!(!are_enough(0, 0, most + 1, true));
        assert!(!are_enough(1, most - 5, 5, true));
        assert!(are_enough(1, most - 5, 6, true));
        assert!(!are_enough(4095, 4095, 1, true));
        assert!(are_enough(4096, 4096, 1, true));
        // Of a local file, one after the other.
        assert!(!are_enough(0, 0, 1, false));
        assert!(are_enough(1, 1, 1, false));
    }
}
