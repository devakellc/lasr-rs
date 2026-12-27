//! Cloud Optimized GeoTIFF files (IO-60): a raster with its overviews, in the order
//! that a reader from afar needs.
//!
//! The file has the header, a few lines by which GDAL knows the order, the directories
//! and their tables, the raster first, then the tiles: those of the smallest overview
//! first and those of the raster last, in each image band after band.
//!
//! An overview is made of the image before it, so all of them are made before the
//! first tile is written. They wait compressed, in memory up to a limit and then in a
//! scratch file. The cells that they are made of pass through memory in strips of some
//! tiles of the overview, so that no more is held of a wide raster ([`Working`]).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::io::{self, Seek, Write};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use lasrust_core::NODATA;
use lasrust_core::crs::Crs;
use lasrust_core::grid::Grid;
use lasrust_core::raster::{ReadTiles, TILE_CELLS, TILE_SIZE, Tile};
use rayon::ThreadPool;

use super::directory::Directory;
use super::overview::{Axis, Block, resample, sizes};
use super::tile::{MOST_BYTES, Slot, unpacked};
use super::{GeoTiffPlan, GeoTiffSummary, MOST, Resampling, Writer, in_order, refused};
use crate::error::Error;
use crate::location::Location;
use crate::warning::Warning;

/// The most columns of tiles of an overview that are made together: wider, more cells
/// are held; narrower, more are read twice.
const STRIP: u32 = 8;
/// The rows of a tile that are made at once.
const ROWS: u32 = 128;
/// The bytes of the cells of a tile.
const RAW: u64 = (TILE_CELLS * size_of::<f32>()) as u64;

/// The most bytes that so many cells take compressed, in so many tiles: what a tile has
/// beyond the edge of its image is all alike, and takes next to nothing.
fn packed(cells: u64, tiles: u64) -> u64 {
    let whole = tiles * MOST_BYTES as u64;
    let apart = cells * size_of::<f32>() as u64 * 110 / 100 + tiles * (RAW / 50);
    apart.min(whole)
}

/// Where the overviews wait when they are more than memory is given for.
pub trait Scratch {
    /// Writes all bytes at a place.
    ///
    /// # Errors
    ///
    /// Those of the file, such as a full disk.
    fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()>;

    /// Fills `bytes` with what was written at a place.
    ///
    /// # Errors
    ///
    /// Those of the file.
    fn read_exact_at(&self, bytes: &mut [u8], at: u64) -> io::Result<()>;
}

/// How [`CogPlan::write`] works. The bytes of the file are the same with any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Working {
    /// How many tiles of the raster are read and not written yet, at most.
    pub tiles: usize,
    /// How many tiles of an overview are made at once.
    pub of_overview: usize,
    /// How many columns of them are made together.
    pub strip: u32,
    /// The bytes of the overviews that wait in memory; the others go to a scratch file.
    pub keep: u64,
}

impl Working {
    /// That with so many tiles at once, however much memory they take
    /// ([`CogPlan::memory`]).
    pub fn new(at_once: usize, keep: u64) -> Self {
        Self {
            tiles: at_once.max(1),
            // One more than the threads, when there are twice as many slots as these.
            of_overview: if at_once < 2 {
                1
            } else {
                at_once.div_ceil(2) + 1
            },
            strip: STRIP,
            keep,
        }
    }
}

/// Everything about a Cloud Optimized GeoTIFF that does not depend on its cells.
#[derive(Clone, Debug)]
pub struct CogPlan {
    /// With the directories of all images.
    raster: GeoTiffPlan,
    resampling: Resampling,
    overviews: Vec<Image>,
}

/// An image of the file.
#[derive(Clone, Copy, Debug)]
struct Image {
    /// Rows and columns.
    size: [u32; 2],
    bands: usize,
}

impl Image {
    fn tiles(&self) -> [u32; 2] {
        self.size.map(|n| n.div_ceil(TILE_SIZE))
    }

    fn tiles_of_band(&self) -> u64 {
        let [rows, cols] = self.tiles();
        u64::from(rows) * u64::from(cols)
    }

    fn count(&self) -> u64 {
        self.tiles_of_band() * self.bands as u64
    }

    /// The tile that is made at a place: band after band, strip after strip, row after
    /// row.
    fn place(&self, place: u64, strip: u32) -> (usize, Tile) {
        let [rows, cols] = self.tiles().map(u64::from);
        let in_band = place % self.tiles_of_band();
        let of_strip = rows * u64::from(strip);
        let first = in_band / of_strip * u64::from(strip);
        let width = (cols - first).min(strip.into());
        let in_strip = in_band % of_strip;
        let tile = Tile {
            row: (in_strip / width) as u32,
            col: (first + in_strip % width) as u32,
        };
        ((place / self.tiles_of_band()) as usize, tile)
    }

    /// The place of a tile in the file.
    fn index(&self, band: usize, tile: Tile) -> usize {
        let in_band = u64::from(tile.row) * u64::from(self.tiles()[1]) + u64::from(tile.col);
        // At most `MOST`.
        (band as u64 * self.tiles_of_band() + in_band) as usize
    }
}

impl CogPlan {
    /// Decides the layout and the CRS of the file at `location`, of a raster with this
    /// grid and a band for each name.
    ///
    /// # Errors
    ///
    /// Those of [`GeoTiffPlan::new`], for the tiles of the overviews too.
    pub fn new<S: Into<String>>(
        location: &Location,
        grid: &Grid,
        bands: impl IntoIterator<Item = S>,
        crs: Option<&Crs>,
        resampling: Resampling,
    ) -> Result<Self, Error> {
        let bands: Vec<String> = bands.into_iter().map(Into::into).collect();
        let sizes = sizes([grid.nrows(), grid.ncols()]);
        let images = sizes.into_iter().map(|size| Image {
            size,
            bands: bands.len(),
        });
        let overviews: Vec<Image> = images.collect();
        let raster = GeoTiffPlan::with(location, grid, bands, crs, |bands, tiles, keys| {
            let of_overviews: Vec<_> = overviews.iter().map(|i| (i.size, i.count())).collect();
            Directory::with_overviews(grid, bands, tiles, keys, &of_overviews)
        })?;
        let tiles = raster.tiles + overviews.iter().map(Image::count).sum::<u64>();
        if tiles > MOST {
            return Err(refused(
                location,
                format!(
                    "it and its overviews would have {tiles} tiles, and at most {MOST} are \
                     written: use a larger resolution or fewer bands"
                ),
            ));
        }
        Ok(Self {
            raster,
            resampling,
            overviews,
        })
    }

    /// As [`GeoTiffPlan::is_big`], the overviews counted.
    pub fn is_big(&self) -> bool {
        self.raster.is_big()
    }

    /// As [`GeoTiffPlan::aux_xml`].
    pub fn aux_xml(&self) -> Option<&str> {
        self.raster.aux_xml()
    }

    /// As [`GeoTiffPlan::warnings`].
    pub fn warnings(&self) -> &[Warning] {
        self.raster.warnings()
    }

    /// How many overviews the file has: none when one tile holds a band.
    pub fn overviews(&self) -> usize {
        self.overviews.len()
    }

    /// The most bytes that [`write`](Self::write) holds when it works so, `keep`
    /// included, but for what the output and the source of the cells hold.
    pub fn memory(&self, working: Working) -> u64 {
        let waiting = working.keep.min(self.waiting());
        let of_raster = self.raster.memory(working.tiles);
        of_raster.max(self.making(working.of_overview, working.strip)) + waiting + self.places()
    }

    /// The most bytes of all overviews, which wait compressed.
    fn waiting(&self) -> u64 {
        let of_image = |image: &Image| {
            let [rows, cols] = image.size.map(u64::from);
            packed(rows * cols * image.bands as u64, image.count())
        };
        self.overviews.iter().map(of_image).sum()
    }

    /// The bytes that say where the tiles of the overviews are.
    fn places(&self) -> u64 {
        let kept: u64 = self.overviews.iter().map(Image::count).sum();
        kept * (size_of::<Kept>() as u64)
    }

    /// The bytes held while an overview is made, but for those that wait.
    fn making(&self, at_once: usize, strip: u32) -> u64 {
        let Some(first) = self.overviews.first() else {
            return 0;
        };
        let works = (at_once as u64).min(first.count()) * Work::BYTES;
        // Of the raster, its slots are not there yet, but its tables are counted.
        self.parts(at_once, strip) * RAW + works + self.raster.tables_memory()
    }

    /// The most tiles that those of an overview are made of at once: those of a strip
    /// that a row of it needs, four rows, and those that are still in work, of the rows
    /// before it or of other strips.
    fn parts(&self, at_once: usize, strip: u32) -> u64 {
        let Some(first) = self.overviews.first() else {
            return 0;
        };
        let grid = &self.raster.grid;
        let width = u64::from(first.tiles()[1].min(strip));
        let before = (at_once as u64 - 1).div_ceil(width);
        let rows = if at_once == 1 { 4 } else { 8 + 2 * before };
        // A low raster has no more in a strip.
        let rows = rows.min(u64::from(grid.tile_rows()) * (before + 2));
        let cols = u64::from(grid.tile_cols().min(2 * strip + 2));
        // Those at the edge of two strips are read for each.
        let is_one = first.tiles()[1] <= strip;
        (rows * cols).min(self.raster.tiles * if is_one { 1 } else { 2 })
    }

    /// The quickest way to work that holds no more than `room` bytes
    /// ([`memory`](Self::memory)), with `at_once` tiles at once at most, of which twice the
    /// threads keep all of them at work; where there is none, the one that holds least.
    pub fn within(&self, at_once: usize, room: u64) -> Working {
        let most = Working::new(at_once, 0);
        let left = room.saturating_sub(self.places());
        // Narrower strips read more twice; fewer tiles at once leave threads idle.
        let ways = (1..=most.of_overview).rev();
        let mut ways = ways.flat_map(|n| [STRIP, 4, 2, 1].map(|strip| (n, strip)));
        let fits = ways.find(|&(n, strip)| self.making(n, strip) <= left);
        let (of_overview, strip) = fits.unwrap_or((1, 1));
        let working = Working {
            tiles: self.raster.within(at_once, left),
            of_overview,
            strip,
            keep: 0,
        };
        let rest = room.saturating_sub(self.memory(working));
        Working {
            keep: rest.min(room / 2),
            ..working
        }
    }

    /// The most bytes that the overviews take in the scratch file, when it is needed at
    /// all: with so much that waits in memory.
    pub fn scratch(&self, keep: u64) -> u64 {
        let all = self.waiting();
        if all <= keep { 0 } else { all }
    }

    /// Writes the file, from the start of `out`, as [`GeoTiffPlan::write`] does, with
    /// the same bytes for every pool and [`Working`]. Every tile is written, also
    /// one without data.
    ///
    /// The overviews wait in memory up to [`Working::keep`] bytes, and then in what `scratch`
    /// makes, which is called once at most.
    ///
    /// # Errors
    ///
    /// Those of [`GeoTiffPlan::write`] and of the scratch file.
    pub fn write<'p, W: Write + Seek>(
        &self,
        cells: &dyn ReadTiles,
        pool: impl Into<Option<&'p ThreadPool>>,
        working: Working,
        scratch: &mut MakeScratch<'_>,
        out: W,
    ) -> Result<(W, GeoTiffSummary), Error> {
        self.raster.check(cells)?;
        let pool = pool.into();
        let write = || -> io::Result<(W, GeoTiffSummary)> {
            let waiting = Waiting {
                room: Cell::new(working.keep),
                scratch: RefCell::new(scratch),
                file: OnceCell::new(),
                end: Cell::new(0),
            };
            let mut made: Vec<Vec<Kept>> = Vec::with_capacity(self.overviews.len());
            for index in 0..self.overviews.len() {
                let overview = self.make(index, cells, &made, (pool, working), &waiting)?;
                made.push(overview);
            }
            // Its slot is not kept while the tiles are written: `memory` has none for it.
            let empty = {
                let mut slot = Slot::default();
                slot.cells().fill(NODATA);
                slot.compress();
                slot.compressed().to_vec()
            };
            let mut writer = Writer::framed(&self.raster.directory, out)?;
            for (index, overview) in made.into_iter().enumerate().rev() {
                writer.begin(1 + index);
                for tile in overview {
                    match waiting.read(&tile)? {
                        Some(tile) => writer.write(&tile)?,
                        None => writer.write(&empty)?,
                    }
                }
            }
            writer.begin(0);
            self.raster
                .compress(cells, pool, working.tiles.max(1), &mut |tile| {
                    writer.write(if tile.is_empty() { &empty } else { tile })
                })?;
            writer.finish(&self.raster.directory)
        };
        write().map_err(|error| Error::Output {
            location: self.raster.location.to_string(),
            error,
        })
    }

    /// Makes an overview of the image before it.
    fn make(
        &self,
        index: usize,
        cells: &dyn ReadTiles,
        made: &[Vec<Kept>],
        (pool, working): (Option<&ThreadPool>, Working),
        waiting: &Waiting<'_>,
    ) -> io::Result<Vec<Kept>> {
        let image = self.overviews[index];
        let (at_once, columns) = (working.of_overview.max(1), working.strip.max(1));
        let before = index.checked_sub(1).map(|i| (self.overviews[i], &made[i]));
        let grid = &self.raster.grid;
        let from = before.map_or([grid.nrows(), grid.ncols()], |(image, _)| image.size);
        let axis = |i: usize| Axis::new(self.resampling, from[i], image.size[i]);
        let axes = [axis(0), axis(1)];
        let mut tiles = vec![Kept::Empty; image.count() as usize];
        // Those that the tiles in work are made of, and the strip that they are of.
        let mut parts: BTreeMap<(u32, u32), Option<Arc<Part>>> = BTreeMap::new();
        let mut strip = None;
        let start = |place: u64, _: &mut Work| {
            let (band, tile) = image.place(place, columns);
            let extent = |i: usize, at: u32| {
                let start = at * TILE_SIZE;
                start..image.size[i].min(start.saturating_add(TILE_SIZE))
            };
            let to = [extent(0, tile.row), extent(1, tile.col)];
            let needed = [axes[0].needed(&to[0]), axes[1].needed(&to[1])];
            let of_tiles = needed.map(|r| r.start / TILE_SIZE..r.end.div_ceil(TILE_SIZE));
            let of_strip = Some((band, tile.col / columns));
            if strip != of_strip {
                strip = of_strip;
                parts.clear();
            }
            parts.retain(|(row, _), _| *row >= of_tiles[0].start);
            let mut taken = Vec::new();
            for row in of_tiles[0].clone() {
                for col in of_tiles[1].clone() {
                    let tile = Tile { row, col };
                    let part = match parts.entry((row, col)) {
                        Entry::Occupied(part) => part.into_mut(),
                        Entry::Vacant(place) => {
                            let part = match before {
                                None => Part::read(cells, band, tile)?,
                                Some((image, kept)) => {
                                    let packed = waiting.read(&kept[image.index(band, tile)])?;
                                    packed.map(Part::packed)
                                }
                            };
                            place.insert(part.map(Arc::new))
                        }
                    };
                    taken.extend(part.clone().map(|part| (tile, part)));
                }
            }
            // Without a value among them there is none in the tile.
            let has_any = !taken.is_empty();
            Ok(has_any.then_some(move |work: &mut Work| work.make(&axes, &to, &taken)))
        };
        in_order(image.count(), pool, at_once, start, &mut |place, work| {
            if let Some(work) = work
                && std::mem::replace(&mut work.made, Ok(false))?
            {
                let (band, tile) = image.place(place, columns);
                tiles[image.index(band, tile)] = waiting.keep(work.slot.compressed())?;
            }
            Ok(())
        })?;
        Ok(tiles)
    }
}

/// A tile of an overview until it is written.
#[derive(Clone, Debug)]
enum Kept {
    /// It has no data.
    Empty,
    Memory(Arc<[u8]>),
    Scratch {
        at: u64,
        len: usize,
    },
}

/// Makes the scratch file, when it is needed.
type MakeScratch<'a> = dyn FnMut() -> io::Result<Box<dyn Scratch>> + 'a;

/// What keeps the tiles of the overviews.
struct Waiting<'a> {
    /// The bytes that may still stay in memory.
    room: Cell<u64>,
    scratch: RefCell<&'a mut MakeScratch<'a>>,
    file: OnceCell<Box<dyn Scratch>>,
    /// The bytes in the file.
    end: Cell<u64>,
}

impl Waiting<'_> {
    fn keep(&self, tile: &[u8]) -> io::Result<Kept> {
        let len = tile.len() as u64;
        if let Some(room) = self.room.get().checked_sub(len) {
            self.room.set(room);
            return Ok(Kept::Memory(tile.into()));
        }
        // No later one goes before it: few would find room, and the file is there.
        self.room.set(0);
        let file = match self.file.get() {
            Some(file) => file,
            None => {
                let file = (self.scratch.borrow_mut())()?;
                self.file.get_or_init(|| file)
            }
        };
        let at = self.end.get();
        file.write_all_at(tile, at)?;
        self.end.set(at + len);
        Ok(Kept::Scratch {
            at,
            len: tile.len(),
        })
    }

    fn read(&self, tile: &Kept) -> io::Result<Option<Arc<[u8]>>> {
        match tile {
            Kept::Empty => Ok(None),
            Kept::Memory(tile) => Ok(Some(tile.clone())),
            &Kept::Scratch { at, len } => {
                let mut bytes = vec![0; len];
                let file = self.file.get().ok_or(io::ErrorKind::NotFound)?;
                file.read_exact_at(&mut bytes, at)?;
                Ok(Some(bytes.into()))
            }
        }
    }
}

/// A tile that cells of an overview are made of, with a value at least.
struct Part {
    /// Nothing for one of the raster.
    packed: Option<Arc<[u8]>>,
    /// Unpacked by the first job that needs them; `None` when they are damaged.
    cells: OnceLock<Option<Vec<f32>>>,
}

impl Part {
    fn read(cells: &dyn ReadTiles, band: usize, tile: Tile) -> io::Result<Option<Self>> {
        let mut own = vec![NODATA; TILE_CELLS];
        let any = cells.read_tile(band, tile, &mut own)?;
        Ok(any.then(|| Self {
            packed: None,
            cells: OnceLock::from(Some(own)),
        }))
    }

    fn packed(tile: Arc<[u8]>) -> Self {
        Self {
            packed: Some(tile),
            cells: OnceLock::new(),
        }
    }

    fn cells(&self) -> io::Result<&[f32]> {
        let cells = (self.cells).get_or_init(|| unpacked(self.packed.as_deref()?));
        cells.as_deref().ok_or_else(|| {
            let reason = "a tile of an overview is not in the scratch file as it was written";
            io::Error::new(io::ErrorKind::InvalidData, reason)
        })
    }
}

/// What a tile of an overview is made in.
struct Work {
    slot: Slot,
    /// The cells that some rows are made of.
    from: Vec<f32>,
    /// Whether the tile has a value.
    made: io::Result<bool>,
}

impl Default for Work {
    fn default() -> Self {
        Self {
            slot: Slot::default(),
            from: Vec::new(),
            made: Ok(false),
        }
    }
}

impl Work {
    /// The slot, and for some 270 rows of 1,040 cells these and the 512 means of each.
    const BYTES: u64 = Slot::BYTES + 3_500_000;

    fn make(&mut self, axes: &[Axis; 2], to: &[Range<u32>; 2], parts: &[(Tile, Arc<Part>)]) {
        self.made = self.try_make(axes, to, parts);
    }

    fn try_make(
        &mut self,
        axes: &[Axis; 2],
        [rows, cols]: &[Range<u32>; 2],
        parts: &[(Tile, Arc<Part>)],
    ) -> io::Result<bool> {
        const WIDTH: usize = TILE_SIZE as usize;
        self.slot.cells().fill(NODATA);
        let from_cols = axes[1].needed(cols);
        let mut first = rows.start;
        while first < rows.end {
            let some = first..rows.end.min(first + ROWS);
            let from_rows = axes[0].needed(&some);
            self.from.clear();
            (self.from).resize(from_rows.len() * from_cols.len(), NODATA);
            for (tile, part) in parts {
                let cells = part.cells()?;
                let shared = |all: &Range<u32>, at: u32| {
                    let start = at * TILE_SIZE;
                    all.start.max(start)..all.end.min(start.saturating_add(TILE_SIZE))
                };
                let shared_cols = shared(&from_cols, tile.col);
                for row in shared(&from_rows, tile.row) {
                    let line = (row - tile.row * TILE_SIZE) as usize * WIDTH;
                    let line = &cells[line + (shared_cols.start - tile.col * TILE_SIZE) as usize..];
                    let to = (row - from_rows.start) as usize * from_cols.len();
                    let to = to + (shared_cols.start - from_cols.start) as usize;
                    let len = shared_cols.len();
                    self.from[to..to + len].copy_from_slice(&line[..len]);
                }
            }
            let from = Block {
                rows: from_rows,
                cols: from_cols.clone(),
                cells: &self.from,
            };
            let to = &mut self.slot.cells()[(first - rows.start) as usize * WIDTH..];
            let to = &mut to[..some.len() * WIDTH];
            resample(*axes, &some, cols, &from, to, WIDTH);
            first = some.end;
        }
        let any = self.slot.cells().iter().any(|&v| v != NODATA);
        if any {
            self.slot.compress();
        }
        Ok(any)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cells that do not compress, in a corner of a tile without data.
    #[test]
    fn a_tile_at_an_edge_waits_in_little_more_than_its_cells() {
        let mut seed = 1u64;
        for rows in [1, 2, 7, 64, 300, 512] {
            for cols in [1, 2, 7, 64, 300, 512] {
                let mut slot = Slot::default();
                slot.cells().fill(NODATA);
                for line in slot.cells().chunks_mut(TILE_SIZE as usize).take(rows) {
                    for v in &mut line[..cols] {
                        seed = seed.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
                        *v = f32::from_bits((seed >> 32) as u32);
                    }
                }
                slot.compress();
                let (found, most) = (
                    slot.compressed().len() as u64,
                    packed((rows * cols) as u64, 1),
                );
                assert!(found <= most, "{rows} x {cols}: {found} of {most}");
            }
        }
    }

    #[test]
    fn a_strip_is_made_before_the_next() {
        let image = Image {
            size: [3 * TILE_SIZE, 17 * TILE_SIZE + 1],
            bands: 2,
        };
        assert_eq!(image.count(), 108);
        let all: Vec<_> = (0..image.count()).map(|p| image.place(p, 8)).collect();
        let at = |band, row, col| (band, Tile { row, col });
        assert_eq!(all[8], at(0, 1, 0));
        assert_eq!(all[24], at(0, 0, 8));
        assert_eq!(all[48..51], [at(0, 0, 16), at(0, 0, 17), at(0, 1, 16)]);
        assert_eq!(all[54], at(1, 0, 0));
        let mut places: Vec<_> = all.iter().map(|&(b, tile)| image.index(b, tile)).collect();
        places.sort_unstable();
        assert!(places.into_iter().eq(0..108));
    }

    /// What a run holds goes by [`CogPlan::parts`]: it follows the tiles in the order in
    /// which they are made, whatever the shape of the raster.
    #[test]
    fn no_more_tiles_are_held_than_counted() {
        let bbox = |rows: u32, cols: u32| {
            let [y, x] = [rows, cols].map(|n| f64::from(n) * f64::from(TILE_SIZE) - 0.5);
            lasrust_core::BoundingBox::new(0.5, 0.5, x, y).unwrap()
        };
        let mut closest = 0.0_f64;
        for ([rows, cols], bands) in [
            ([40, 40], 1),
            ([2, 100], 1),
            ([4, 60], 1),
            ([100, 2], 1),
            ([1, 90], 2),
            ([2, 18], 9),
            ([3, 3], 9),
            ([21, 35], 2),
        ] {
            let grid = Grid::aligned(&bbox(rows, cols), 1.0).unwrap();
            let names = (0..bands).map(|b| b.to_string());
            let location = Location::local("a.tif");
            let plan = CogPlan::new(&location, &grid, names, None, Resampling::Cubic).unwrap();
            for at_once in [1, 2, 3, 5, 9, 17, 33] {
                for strip in [1, 2, 4, 8] {
                    let bound = plan.parts(at_once, strip);
                    let mut before = Image {
                        size: [grid.nrows(), grid.ncols()],
                        bands,
                    };
                    let mut most = 0;
                    for image in &plan.overviews {
                        most = most.max(held(*image, before, at_once, strip));
                        before = *image;
                    }
                    let what = format!("{rows} {cols} {bands}: {at_once} {strip}");
                    assert!(most <= bound, "{what}: {most} of {bound}");
                    closest = closest.max(most as f64 / bound as f64);
                }
            }
        }
        assert!(closest > 0.9, "{closest}");
    }

    /// The most tiles that those in work and the map of the current strip hold.
    fn held(image: Image, before: Image, at_once: usize, strip: u32) -> u64 {
        let axis = |i: usize| Axis::new(Resampling::Cubic, before.size[i], image.size[i]);
        let axes = [axis(0), axis(1)];
        // By the number of the strip, for each reads its own.
        let mut works: std::collections::VecDeque<Vec<_>> = Default::default();
        let mut map = std::collections::BTreeSet::new();
        let (mut number, mut last, mut most) = (0, None, 0);
        for place in 0..image.count() {
            let (band, tile) = image.place(place, strip);
            let needed = [(0, tile.row), (1, tile.col)].map(|(i, at)| {
                let start = at * TILE_SIZE;
                let end = image.size[i].min(start + TILE_SIZE);
                let cells = axes[i].needed(&(start..end));
                cells.start / TILE_SIZE..cells.end.div_ceil(TILE_SIZE)
            });
            if last != Some((band, tile.col / strip)) {
                last = Some((band, tile.col / strip));
                number += 1;
                map.clear();
            }
            map.retain(|&(_, row, _)| row >= needed[0].start);
            let rows = needed[0].clone();
            let work: Vec<_> = rows
                .flat_map(|row| needed[1].clone().map(move |col| (number, row, col)))
                .collect();
            map.extend(work.iter().copied());
            works.push_back(work);
            if works.len() > at_once {
                works.pop_front();
            }
            let mut all = map.clone();
            all.extend(works.iter().flatten().copied());
            most = most.max(all.len() as u64);
        }
        most
    }

    #[test]
    fn the_work_fits_the_room() {
        let bbox = lasrust_core::BoundingBox::new(0.5, 0.5, 20479.5, 20479.5).unwrap();
        let grid = Grid::aligned(&bbox, 1.0).unwrap();
        let location = Location::local("a.tif");
        let plan = CogPlan::new(&location, &grid, ["a"], None, Resampling::Cubic).unwrap();
        let most = plan.within(32, u64::MAX);
        assert_eq!(
            most,
            Working {
                keep: most.keep,
                ..Working::new(32, 0)
            }
        );
        assert_eq!(plan.scratch(most.keep), 0);
        // The least that it takes, some 24 MiB.
        let least = plan.memory(plan.within(32, 0));
        assert!(least < 26 << 20, "{least}");
        let mut threads = std::collections::BTreeSet::new();
        let mut strips = std::collections::BTreeSet::new();
        for room in (least..600 << 20).step_by(5 << 20) {
            let working = plan.within(32, room);
            assert!(plan.memory(working) <= room, "{room}: {working:?}");
            assert!(working.keep <= room / 2);
            threads.insert(working.of_overview);
            strips.insert(working.strip);
        }
        assert!(
            threads.len() > 8 && strips.len() == 4,
            "{threads:?} {strips:?}"
        );
        assert!(plan.scratch(0) > 500 << 20);
    }
}
