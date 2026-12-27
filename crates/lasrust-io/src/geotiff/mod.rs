//! Rasters (5.11): writing tiled GeoTIFF files (IO-55) with their CRS (IO-56),
//! and the VRT that shows the files of the chunks of a run as one raster
//! ([`VrtPlan`], IO-58); and reading GeoTIFF files, by window ([`GeoTiff`],
//! IO-59).
//!
//! A file is written in two steps:
//!
//! 1. [`GeoTiffPlan::new`] decides everything that does not depend on the
//!    cells, from the grid, the names of the bands and the CRS. What cannot be
//!    written is refused here, before a point is read (EN-10).
//! 2. [`GeoTiffPlan::write`] takes the cells tile by tile from a [`ReadTiles`],
//!    compresses them on the pool of the caller and writes them in order, so
//!    that the file is the same bytes for every number of threads (EN-40).
//!
//! The file has the header, the directory and its tables first, then the tiles,
//! band after band, each band row by row from the north. The tables of the
//! tiles are known last: the output is written from its start to its end, then
//! the tables are written over, so that it must seek ([`Seek`]).
//!
//! A file that was not written to its end opens as a sound raster, whose cells
//! are all no-data: its directory is there, and its tables are still zeros. Who
//! writes one to a file must therefore write it under another name and rename it
//! when [`GeoTiffPlan::write`] has returned without an error, as EN-39 asks of
//! every output.
//!
//! The CRS that a GeoTIFF file cannot hold goes into another beside it
//! ([`GeoTiffPlan::aux_xml`], [`aux_xml_path`]). Who replaces a raster removes
//! what the old one left beside it ([`remove_beside`]).

mod cog;
mod crs;
mod directory;
mod overview;
mod read;
mod tile;
mod vrt;
mod xml;

use std::collections::BTreeMap;
use std::io::{self, Seek, SeekFrom, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use lasrust_core::crs::Crs;
use lasrust_core::grid::Grid;
use lasrust_core::raster::{ReadTiles, TILE_SIZE, Tile};
use rayon::ThreadPool;

pub use self::cog::{CogPlan, Scratch, Working};
pub use self::overview::Resampling;
pub use self::read::{GeoTiff, Placement, aux_xml_crs};
pub use self::vrt::VrtPlan;

pub(crate) use self::crs::wkt as crs_wkt;
pub(crate) use self::xml::text as xml_text;

use self::directory::{Directory, Value};
use self::tile::Slot;
use crate::error::Error;
use crate::location::Location;
use crate::warning::{Warning, WarningKind};

/// The most rows, columns and tiles of a raster: what GDAL counts them with.
const MOST: u64 = i32::MAX as u64;
/// The most bands, a 16-bit number in the file.
const MAX_BANDS: usize = u16::MAX as usize;

/// Everything about a GeoTIFF file that does not depend on its cells.
#[derive(Clone, Debug)]
pub struct GeoTiffPlan {
    location: Location,
    grid: Grid,
    bands: Vec<String>,
    tiles: u64,
    directory: Directory,
    aux_xml: Option<String>,
    warnings: Vec<Warning>,
}

/// What was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GeoTiffSummary {
    /// The bytes of the file.
    pub bytes: u64,
    /// The tiles in the file.
    pub tiles: u64,
    /// The tiles left out, which hold only no-data (IO-57).
    pub omitted: u64,
}

impl GeoTiffPlan {
    /// Decides the layout and the CRS of the file at `location`, of a raster
    /// with this grid and a band for each name.
    ///
    /// # Errors
    ///
    /// No band, or more than 65,535; more rows, columns or tiles than GDAL
    /// counts, 2,147,483,647.
    pub fn new<S: Into<String>>(
        location: &Location,
        grid: &Grid,
        bands: impl IntoIterator<Item = S>,
        crs: Option<&Crs>,
    ) -> Result<Self, Error> {
        let bands = bands.into_iter().map(Into::into).collect();
        Self::with(location, grid, bands, crs, |bands, tiles, keys| {
            Directory::new(grid, bands, tiles, keys)
        })
    }

    /// With what `directory` makes of the bands, the number of tiles and the keys.
    fn with(
        location: &Location,
        grid: &Grid,
        bands: Vec<String>,
        crs: Option<&Crs>,
        directory: impl FnOnce(&[String], u64, Option<crs::Keys>) -> Directory,
    ) -> Result<Self, Error> {
        let refused = |reason: String| refused(location, reason);
        if bands.is_empty() || bands.len() > MAX_BANDS {
            return Err(refused(format!(
                "it would have {} bands, and a GeoTIFF file has 1 to {MAX_BANDS}",
                bands.len()
            )));
        }
        let (ncols, nrows) = (grid.ncols(), grid.nrows());
        if u64::from(ncols.max(nrows)) > MOST {
            return Err(refused(format!(
                "it would have {ncols} columns and {nrows} rows, and GDAL reads at most {MOST} \
                 of each: use a larger resolution"
            )));
        }
        // Below 2^44 and 2^60.
        let of_band = u64::from(grid.tile_rows()) * u64::from(grid.tile_cols());
        let tiles = of_band * bands.len() as u64;
        if tiles > MOST {
            return Err(refused(format!(
                "its {ncols} columns, {nrows} rows and {} bands make {tiles} tiles of {TILE_SIZE} \
                 by {TILE_SIZE} cells, and GDAL reads at most {MOST}: use a larger resolution or \
                 fewer bands",
                bands.len()
            )));
        }
        let crs = crs::projection(location, crs);
        let directory = directory(&bands, tiles, crs.keys);
        let warning = |reason| Warning {
            location: location.clone(),
            kind: WarningKind::CrsNotWritten { reason },
        };
        Ok(Self {
            location: location.clone(),
            grid: *grid,
            bands,
            tiles,
            directory,
            aux_xml: crs.aux_xml,
            warnings: crs.warning.map(warning).into_iter().collect(),
        })
    }

    /// Whether the file is a BigTIFF, which some programs other than GDAL do
    /// not read: it is when tiles that do not compress would pass 4 GiB.
    pub fn is_big(&self) -> bool {
        self.directory.is_big()
    }

    /// What belongs into the file [`aux_xml_path`] beside the raster: its CRS,
    /// when GeoTIFF keys cannot hold it and its WKT is known (IO-56). With
    /// `None` no such file may lie there.
    pub fn aux_xml(&self) -> Option<&str> {
        self.aux_xml.as_deref()
    }

    /// What the file will not hold of the CRS: at most one warning.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// The most bytes that [`write`](Self::write) holds with `at_once` tiles at
    /// once: some 3.5 MiB for each, and 12 bytes for each tile of the raster.
    /// What the output and the source of the cells hold is not counted.
    pub fn memory(&self, at_once: usize) -> u64 {
        // No more are made than there are tiles.
        let slots = (at_once.max(1) as u64).min(self.tiles);
        slots * Slot::BYTES + self.tables_memory()
    }

    /// How many tiles at once stay within `room` bytes ([`memory`](Self::memory)): no
    /// more than `at_once`, and one at least.
    pub fn within(&self, at_once: usize, room: u64) -> usize {
        let slots = room.saturating_sub(self.tables_memory()) / Slot::BYTES;
        at_once.min(slots as usize).max(1)
    }

    /// The bytes of the tables and the directory.
    fn tables_memory(&self) -> u64 {
        self.tiles * 12 + self.directory.len()
    }

    /// Writes the file, from the start of `out`.
    ///
    /// The cells are read and the file is written on this thread, which may
    /// wait for a disk; the tiles are compressed on `pool`, at most `at_once`
    /// read and not written yet at a time. Twice the threads of the pool keep
    /// all of them at work. Neither changes a byte of the file. On a thread of
    /// `pool` itself it works too, and holds up what else the pool does. `None` is
    /// the global pool of rayon.
    ///
    /// # Errors
    ///
    /// Those of `cells` and of `out`, and cells of another grid or other bands
    /// than the plan's, a fault of the caller. The output is then incomplete, and GDAL may read
    /// it as a raster without data all the same: it must not get the name of
    /// the raster.
    pub fn write<'p, W: Write + Seek>(
        &self,
        cells: &dyn ReadTiles,
        pool: impl Into<Option<&'p ThreadPool>>,
        at_once: usize,
        out: W,
    ) -> Result<(W, GeoTiffSummary), Error> {
        self.check(cells)?;
        let failed = |error| Error::Output {
            location: self.location.to_string(),
            error,
        };
        let mut writer = Writer::create(&self.directory, out).map_err(failed)?;
        self.compress(cells, pool.into(), at_once.max(1), &mut |tile| {
            writer.write(tile)
        })
        .map_err(failed)?;
        writer.finish(&self.directory).map_err(failed)
    }

    /// Whether the cells are those of the plan.
    fn check(&self, cells: &dyn ReadTiles) -> Result<(), Error> {
        let names = (0..cells.band_count()).map(|i| cells.band_name(i));
        if cells.grid() != &self.grid || !names.eq(self.bands.iter().map(String::as_str)) {
            return Err(refused(
                &self.location,
                "its cells are not of the grid and the bands it was planned for".into(),
            ));
        }
        Ok(())
    }

    /// The place of a tile, counted as in the file.
    fn place(&self, index: u64) -> (usize, Tile) {
        let cols = u64::from(self.grid.tile_cols());
        let of_band = cols * u64::from(self.grid.tile_rows());
        let in_band = index % of_band;
        let tile = Tile {
            row: (in_band / cols) as u32,
            col: (in_band % cols) as u32,
        };
        ((index / of_band) as usize, tile)
    }

    /// Gives `write` the compressed bytes of every tile, in order, without
    /// those of a tile that is left out.
    fn compress(
        &self,
        cells: &dyn ReadTiles,
        pool: Option<&ThreadPool>,
        at_once: usize,
        write: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let start = |index, slot: &mut Slot| {
            let (band, tile) = self.place(index);
            let any = cells.read_tile(band, tile, slot.cells())?;
            Ok(any.then_some(Slot::compress))
        };
        in_order(self.tiles, pool, at_once, start, &mut |_, slot| {
            write(slot.map_or(&[], |slot| slot.compressed()))
        })
    }
}

/// Does `count` jobs on the pool and gives `end` their results in order. `start` is
/// called on this thread, in order too, with the place of a job and what it works on,
/// of which `at_once` are made at most. It gives the job, or `None` where there is
/// nothing to do, and so nothing to end with.
fn in_order<S, J>(
    count: u64,
    pool: Option<&ThreadPool>,
    at_once: usize,
    mut start: impl FnMut(u64, &mut S) -> io::Result<Option<J>>,
    end: &mut dyn FnMut(u64, Option<&mut S>) -> io::Result<()>,
) -> io::Result<()>
where
    S: Default + Send + 'static,
    J: FnOnce(&mut S) + Send + 'static,
{
    // A thread of the pool that waited for the others could be the one
    // they wait for: it works for them instead.
    let of_pool = pool.map_or_else(
        rayon::current_thread_index,
        ThreadPool::current_thread_index,
    );
    let of_pool = of_pool.is_some();
    let (done, results) = mpsc::channel::<(u64, thread::Result<Box<S>>)>();
    let mut free: Vec<Box<S>> = Vec::new();
    let mut made = 0;
    // Those that wait for one before them; `None` for one without a job.
    let mut ready: BTreeMap<u64, Option<Box<S>>> = BTreeMap::new();
    let (mut started, mut ended) = (0, 0);
    in_scope(pool, |scope| {
        while ended < count {
            // One without a job holds nothing: its place alone is kept, for
            // no more of them than twice those held.
            let room = ready.len() < at_once.saturating_mul(2);
            let slot = if started < count && room {
                free.pop().or_else(|| {
                    (made < at_once).then(|| {
                        made += 1;
                        Box::default()
                    })
                })
            } else {
                None
            };
            if let Some(mut slot) = slot {
                let index = started;
                started += 1;
                if let Some(job) = start(index, &mut slot)? {
                    let done = done.clone();
                    scope.spawn(move |_| {
                        // Whoever waits for the result must hear of a panic.
                        let work = AssertUnwindSafe(|| job(&mut slot));
                        let result = panic::catch_unwind(work).map(|()| slot);
                        // Nobody listens any more after an error.
                        let _ = done.send((index, result));
                    });
                } else {
                    free.push(slot);
                    ready.insert(index, None);
                }
                while let Ok((index, result)) = results.try_recv() {
                    ready.insert(index, Some(finished(result)));
                }
            } else if !ready.contains_key(&ended) {
                // The next one is being worked on.
                let (index, result) = if of_pool {
                    loop {
                        match results.try_recv() {
                            Ok(result) => break result,
                            Err(_) => {
                                if rayon::yield_now() != Some(rayon::Yield::Executed) {
                                    thread::yield_now();
                                }
                            }
                        }
                    }
                } else {
                    results.recv().map_err(io::Error::other)?
                };
                ready.insert(index, Some(finished(result)));
            }
            while let Some(mut slot) = ready.remove(&ended) {
                end(ended, slot.as_deref_mut())?;
                free.extend(slot);
                ended += 1;
            }
        }
        Ok(())
    })
}

/// Runs `body` on this thread, which gives jobs to the pool through the scope.
fn in_scope<'scope, T>(
    pool: Option<&ThreadPool>,
    body: impl FnOnce(&rayon::Scope<'scope>) -> T,
) -> T {
    match pool {
        Some(pool) => pool.in_place_scope(body),
        None => rayon::in_place_scope(body),
    }
}

/// What a job worked on, or the panic that it ended with.
fn finished<S>(result: thread::Result<Box<S>>) -> Box<S> {
    result.unwrap_or_else(|panic| panic::resume_unwind(panic))
}

fn refused(location: &Location, reason: String) -> Error {
    Error::RasterNotWritten {
        location: location.to_string(),
        reason,
    }
}

/// Writes the tiles after the directories, and the tables when they are known.
struct Writer<W> {
    out: W,
    /// Those of each image, by the place of its directory.
    tables: Vec<Table>,
    /// The image whose tiles are written.
    image: usize,
    /// Whether what [`FRAME`](tile::FRAME) says is around the tiles. They then follow
    /// each other without a gap, as GDAL expects.
    framed: bool,
    /// The bytes written.
    end: u64,
    omitted: u64,
}

/// Where the tiles of an image are, and how long they are.
struct Table {
    offsets: Vec<u64>,
    counts: Vec<u32>,
}

impl<W: Write + Seek> Writer<W> {
    fn create(directory: &Directory, out: W) -> io::Result<Self> {
        Self::new(directory, false, out)
    }

    fn framed(directory: &Directory, out: W) -> io::Result<Self> {
        Self::new(directory, true, out)
    }

    fn new(directory: &Directory, framed: bool, mut out: W) -> io::Result<Self> {
        out.seek(SeekFrom::Start(0))?;
        directory.write(&mut out)?;
        let tables = directory.tiles().iter().map(|&tiles| {
            // At most `MOST`.
            let tiles = usize::try_from(tiles).map_err(io::Error::other)?;
            Ok(Table {
                offsets: Vec::with_capacity(tiles),
                counts: Vec::with_capacity(tiles),
            })
        });
        Ok(Self {
            out,
            tables: tables.collect::<io::Result<_>>()?,
            image: 0,
            framed,
            end: directory.len(),
            omitted: 0,
        })
    }

    /// The tiles that follow are of the image of this directory.
    fn begin(&mut self, image: usize) {
        self.image = image;
    }

    /// The next tile; without bytes, one left out.
    fn write(&mut self, tile: &[u8]) -> io::Result<()> {
        let table = &mut self.tables[self.image];
        if tile.is_empty() {
            table.offsets.push(0);
            table.counts.push(0);
            self.omitted += 1;
            return Ok(());
        }
        let len = tile.len() as u32;
        if self.framed {
            self.out.write_all(&len.to_le_bytes())?;
            self.end += 4;
        }
        self.out.write_all(tile)?;
        table.offsets.push(self.end);
        table.counts.push(len);
        self.end += u64::from(len);
        if self.framed {
            // Deflate ends with a checksum of four bytes.
            self.out.write_all(&tile[tile.len() - 4..])?;
            self.end += 4;
        } else if !self.end.is_multiple_of(2) {
            // Everything in a TIFF file starts at an even byte.
            self.out.write_all(&[0])?;
            self.end += 1;
        }
        Ok(())
    }

    fn finish(mut self, directory: &Directory) -> io::Result<(W, GeoTiffSummary)> {
        let out = &mut self.out;
        let mut tiles = 0;
        for (table, places) in self.tables.iter().zip(directory.tables()) {
            let [offsets, counts] = *places;
            write_table(out, offsets, table.offsets.iter().copied())?;
            write_table(out, counts, table.counts.iter().map(|&c| u64::from(c)))?;
            tiles += table.offsets.len() as u64;
        }
        out.seek(SeekFrom::Start(self.end))?;
        out.flush()?;
        let summary = GeoTiffSummary {
            bytes: self.end,
            tiles: tiles - self.omitted,
            omitted: self.omitted,
        };
        Ok((self.out, summary))
    }
}

/// Writes the values of a table where the directory left room for them.
fn write_table(
    out: &mut (impl Write + Seek),
    (at, of): (u64, Value),
    values: impl Iterator<Item = u64>,
) -> io::Result<()> {
    out.seek(SeekFrom::Start(at))?;
    let mut bytes = Vec::with_capacity(1 << 16);
    for value in values {
        // A file that is no BigTIFF ends before 4 GiB, whatever its tiles hold.
        match of {
            Value::Long => bytes.extend((value as u32).to_le_bytes()),
            _ => bytes.extend(value.to_le_bytes()),
        }
        if bytes.len() >= 1 << 16 {
            out.write_all(&bytes)?;
            bytes.clear();
        }
    }
    out.write_all(&bytes)
}

/// The file in which GDAL looks for what a raster file does not say of itself:
/// `<name>.aux.xml` beside it, for `<name>` with its extension.
pub fn aux_xml_path(raster: &Path) -> PathBuf {
    let mut name = raster.as_os_str().to_owned();
    name.push(".aux.xml");
    name.into()
}

/// The files that GDAL takes for a part of a raster, a GeoTIFF or a VRT, by
/// their names: `<name>.aux.xml` ([`aux_xml_path`]), its overviews `<name>.ovr`
/// and its mask `<name>.msk`.
pub fn beside(raster: &Path) -> [PathBuf; 3] {
    let with = |end| {
        let mut name = raster.as_os_str().to_owned();
        name.push(end);
        name.into()
    };
    [aux_xml_path(raster), with(".ovr"), with(".msk")]
}

/// Removes what an old raster left [`beside`] the one that replaced it, which
/// GDAL would take for parts of the new one (IO-56), and gives what it removed.
/// To be called once the new raster has its name. It leaves the `.aux.xml`
/// alone when `has_aux_xml` says that the new raster has one of its own
/// ([`GeoTiffPlan::aux_xml`]), and every file that `is_input` says the run
/// reads.
///
/// # Errors
///
/// A file is there and cannot be removed. The others are removed all the same.
pub fn remove_beside(
    raster: &Path,
    has_aux_xml: bool,
    is_input: impl Fn(&Path) -> bool,
) -> Result<Vec<PathBuf>, Error> {
    let mut removed = Vec::new();
    let mut failed = None;
    for path in beside(raster).into_iter().skip(usize::from(has_aux_xml)) {
        if path.symlink_metadata().is_ok() && is_input(&path) {
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => removed.push(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                failed.get_or_insert(Error::Output {
                    location: path.display().to_string(),
                    error,
                });
            }
        }
    }
    failed.map_or(Ok(removed), Err)
}

#[cfg(test)]
mod tests;
