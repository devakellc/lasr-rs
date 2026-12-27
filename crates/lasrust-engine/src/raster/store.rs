//! The store in which the cells of a merged raster meet (IO-57).

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use lasrust_core::{Grid, NODATA, ReadTiles, TILE_CELLS, TILE_SIZE, Tile};

use super::{ChunkCells, Merge, Patch, Rank};
use crate::output::ScratchFile;

/// The bytes of the cells of a tile of a band, and of the chunks that wrote
/// them where these must be known.
const TILE_BYTES: u64 = 4 * TILE_CELLS as u64;

/// The least memory that a store works in: that of a tile with the chunks that
/// wrote its cells.
pub const MIN_MEMORY: u64 = 2 * TILE_BYTES;

/// The most that the store of a merged raster takes (IO-57): it is in
/// memory when it needs no more, 8,192 × 16,384 cells of a metric that streams or
/// half of them of another, and has a scratch file otherwise.
pub const STORE_MEMORY: u64 = 256 << 20;

/// The limit of the store of each of the merged rasters of a run (IO-57): a
/// quarter of the budget for all of them, but no more than [`STORE_MEMORY`] and
/// no less than [`MIN_MEMORY`] for one.
pub fn store_memory(budget: u64, rasters: usize) -> u64 {
    (budget / 4 / (rasters.max(1) as u64)).clamp(MIN_MEMORY, STORE_MEMORY)
}

/// The bytes that go to the scratch file, or come from it, at a time.
const PIECE: usize = 1 << 16;

/// What a merged raster is made of.
#[derive(Clone, Debug)]
pub struct Layout {
    grid: Grid,
    bands: Vec<(String, Merge)>,
    of_queries: bool,
}

impl Layout {
    /// The bands of a raster, by name, and how the cells of each are merged.
    ///
    /// # Errors
    ///
    /// No band.
    pub fn new<S: Into<String>>(
        grid: Grid,
        bands: impl IntoIterator<Item = (S, Merge)>,
    ) -> Result<Self, lasrust_core::Error> {
        let bands: Vec<_> = bands
            .into_iter()
            .map(|(name, m)| (name.into(), m))
            .collect();
        if bands.is_empty() {
            return Err(lasrust_core::Error::NoBand);
        }
        Ok(Self {
            grid,
            bands,
            of_queries: false,
        })
    }

    /// The same, where a cell of a metric that streams is that of one query (DM-32,
    /// [`MergedCells::tells_queries`](super::MergedCells::tells_queries)).
    #[must_use]
    pub fn of_queries(self, of_queries: bool) -> Self {
        Self { of_queries, ..self }
    }

    /// The grid.
    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    /// The bands, in order.
    pub fn bands(&self) -> &[(String, Merge)] {
        &self.bands
    }

    /// How often 4 bytes a cell of a band takes, at most: once more where the store has
    /// to know who wrote it.
    fn columns(&self, band: usize) -> u64 {
        match self.of_queries || self.bands[band].1 == Merge::First {
            true => 2,
            false => 1,
        }
    }

    /// The memory of a store that holds every cell, at most: 4 bytes for each
    /// cell and band, in whole tiles, and 4 more for a band of
    /// [`Merge::First`], and for every band [of queries](Self::of_queries), for the
    /// chunk that wrote each cell.
    pub fn bytes(&self) -> u64 {
        let tiles = u64::from(self.grid.tile_rows()) * u64::from(self.grid.tile_cols());
        let units: u64 = (0..self.bands.len()).map(|band| self.columns(band)).sum();
        tiles.saturating_mul(units).saturating_mul(TILE_BYTES)
    }

    /// What a store of this raster takes of a limit: what the run sets aside for
    /// it (EN-23).
    pub fn memory(&self, limit: u64) -> u64 {
        self.bytes().min(limit.max(MIN_MEMORY))
    }

    /// Whether a store with this limit may need a scratch file.
    pub fn spills(&self, limit: u64) -> bool {
        self.bytes() > limit.max(MIN_MEMORY)
    }
}

/// The cells of a merged raster while the chunks of a run write them, or, in
/// memory, those of the raster that a chunk writes to a file of its own.
///
/// Any thread may [`merge`](Self::merge), several at once and in any order: the
/// raster is the same (DM-32). It keeps tiles of 512 × 512 cells of a band, only
/// those that got a value, in memory up to its limit. Beyond it, those that were
/// not used for longest go to the scratch file, and come back when a chunk
/// writes in them again.
///
/// `merge` and [`read_tile`](ReadTiles::read_tile) can wait for a disk and for
/// another thread: they are for the thread of a chunk, not for the pool (EN-19),
/// unless the store has no scratch file.
///
/// An error ends it: a chunk may be merged in part then, so every later call
/// gives the error again, and no raster can be read.
#[derive(Debug)]
pub struct Store {
    layout: Layout,
    limit: u64,
    scratch: Option<ScratchFile>,
    state: Mutex<State>,
    /// A tile was put back, or memory given back.
    changed: Condvar,
}

/// A tile of a band.
type Id = (usize, Tile);

#[derive(Debug, Default)]
struct State {
    tiles: HashMap<Id, Entry>,
    /// The tiles in memory that no thread uses, by when they were last used.
    idle: BTreeMap<u64, Id>,
    uses: u64,
    /// The bytes of the tiles in memory, and of those that are to be there.
    used: u64,
    /// The most that `used` was.
    peak: u64,
    /// The end of the scratch file.
    end: u64,
    failed: Option<(io::ErrorKind, String)>,
}

#[derive(Debug, Default)]
struct Entry {
    /// Its place in the scratch file, once it had one.
    at: Option<u64>,
    held: Held,
}

/// Where a tile is.
#[derive(Debug, Default)]
enum Held {
    /// A thread has it.
    #[default]
    Taken,
    /// In memory, with its place in `State::idle`.
    Here(Arc<Cells>, u64),
    /// In the scratch file, which holds the writers of the cells only when there
    /// were several.
    Away(Option<Writer>),
}

/// The cells of a tile of a band.
#[derive(Clone, Debug)]
struct Cells {
    bits: Vec<u32>,
    writers: Writers,
}

/// A chunk that wrote a cell, and its rank: the lower one wins.
type Writer = u32;

/// Who wrote the cells of a tile.
#[derive(Clone, Debug)]
enum Writers {
    /// This chunk or this query alone, or, where the values of all are put together,
    /// whoever.
    One(Writer),
    /// For each cell. What it says of a cell without a value does not count.
    Each(Vec<Writer>),
}

impl Writers {
    fn one(&self) -> Option<Writer> {
        match self {
            Self::One(writer) => Some(*writer),
            Self::Each(_) => None,
        }
    }
}

/// The bytes of a tile whose cells were written by one chunk or by several.
fn bytes_of(one: Option<Writer>) -> u64 {
    if one.is_some() {
        TILE_BYTES
    } else {
        2 * TILE_BYTES
    }
}

impl Cells {
    fn bytes(&self) -> u64 {
        bytes_of(self.writers.one())
    }

    fn write(&self, file: &ScratchFile, mut at: u64) -> io::Result<()> {
        let mut bytes = vec![0; PIECE];
        let writers = match &self.writers {
            Writers::One(_) => &[][..],
            Writers::Each(writers) => writers,
        };
        for column in [&self.bits, writers] {
            // A column is a whole number of pieces.
            for piece in column.chunks(PIECE / 4) {
                let (cells, _) = bytes.as_chunks_mut();
                for (bytes, bits) in cells.iter_mut().zip(piece) {
                    *bytes = bits.to_le_bytes();
                }
                file.write_all_at(&bytes, at)?;
                at += PIECE as u64;
            }
        }
        Ok(())
    }

    fn read(file: &ScratchFile, at: u64, one: Option<Writer>) -> io::Result<Self> {
        let column = |at: u64| {
            let mut column = Vec::with_capacity(TILE_CELLS);
            each_bits(file, at, |bits| column.push(bits))?;
            Ok::<_, io::Error>(column)
        };
        Ok(Self {
            bits: column(at)?,
            writers: match one {
                Some(writer) => Writers::One(writer),
                None => Writers::Each(column(at + TILE_BYTES)?),
            },
        })
    }
}

/// Calls `each` with the bits of the cells of a tile at a place of the file.
fn each_bits(file: &ScratchFile, mut at: u64, mut each: impl FnMut(u32)) -> io::Result<()> {
    let mut bytes = vec![0; PIECE];
    for _ in 0..TILE_BYTES as usize / PIECE {
        file.read_exact_at(&mut bytes, at)?;
        let (cells, _) = bytes.as_chunks();
        cells
            .iter()
            .for_each(|&bits| each(u32::from_le_bytes(bits)));
        at += PIECE as u64;
    }
    Ok(())
}

/// The place of a cell in its tile.
fn within(cell: lasrust_core::Cell) -> usize {
    (cell.row % TILE_SIZE * TILE_SIZE + cell.col % TILE_SIZE) as usize
}

impl Store {
    /// A store that keeps all of the raster in memory, [`Layout::bytes`] at most.
    pub fn in_memory(layout: Layout) -> Self {
        Self::new(layout, u64::MAX, None)
    }

    /// A store that keeps at most `limit` bytes of cells in memory, at least
    /// [`MIN_MEMORY`], and the others in `scratch`, which
    /// [`OutputFiles::scratch`](crate::output::OutputFiles::scratch) makes
    /// beside the output. The file grows to the tiles that did not fit,
    /// [`Layout::bytes`] at most.
    pub fn with_scratch(layout: Layout, limit: u64, scratch: ScratchFile) -> Self {
        Self::new(layout, limit.max(MIN_MEMORY), Some(scratch))
    }

    fn new(layout: Layout, limit: u64, scratch: Option<ScratchFile>) -> Self {
        Self {
            layout,
            limit,
            scratch,
            state: Mutex::default(),
            changed: Condvar::new(),
        }
    }

    /// Whether no chunk gave it a value.
    pub fn is_empty(&self) -> bool {
        self.lock().tiles.is_empty()
    }

    /// What the raster is made of.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The most bytes of cells that it had in memory.
    pub fn peak(&self) -> u64 {
        self.lock().peak
    }

    /// Adds what a chunk gives to the cells, in one patch or in several. The
    /// chunks may come in any order, and so may the patches of one, but for two
    /// that both have a value for a cell of a band of [`Merge::First`]: the one
    /// that comes first stays, so a chunk gives such a cell once. Of the cells of the
    /// patch only those count that the chunk writes: by [`ChunkCells::rank`] for a band
    /// of [`Merge::First`], and by [`ChunkCells::query_of`] for the others, whose values
    /// are put together for one query and not for several.
    ///
    /// # Errors
    ///
    /// The scratch file cannot be written, as on a full disk, or read. The error
    /// names its directory. It concerns the run and not the chunk alone.
    ///
    /// # Panics
    ///
    /// When the patch has other bands than the store, or cells outside its grid,
    /// or when the run has 2³⁰ chunks.
    pub fn merge(&self, cells: &ChunkCells, patch: &Patch) -> io::Result<()> {
        let rules = self.layout.bands.iter().map(|(_, merge)| *merge);
        assert!(patch.rules().eq(rules), "a patch of other bands");
        let place = u32::try_from(cells.place()).ok().filter(|p| p >> 30 == 0);
        let place = place.expect("fewer than 2³⁰ chunks");
        for tile in patch.tiles() {
            for (band, rule) in patch.rules().enumerate() {
                self.merge_tile((band, tile), rule, place, cells, patch)?;
            }
        }
        // Also when the patch gives nothing.
        self.lock().check()
    }

    fn merge_tile(
        &self,
        id: Id,
        rule: Merge,
        place: u32,
        cells: &ChunkCells,
        patch: &Patch,
    ) -> io::Result<()> {
        let bits = patch.bits(id.0);
        let empty = rule.empty();
        // Above the place the rank, and above that whether it is the default (D428). There
        // are no more queries than chunks were given.
        let writer = |cell, slot| match rule {
            Merge::First => cells.rank(cell).map(|rank| {
                let rank = match rank {
                    Rank::Core => 0,
                    Rank::Edge => 1 << 30,
                };
                u32::from(patch.has_default(slot)) << 31 | rank | place
            }),
            _ => cells.query_of(cell).map(|query| query as u32),
        };
        // The writers of what it gives here: none, one or more.
        let (mut first, mut several) = (None, false);
        patch.any_in(id.1, |cell, slot| {
            if bits[slot] != empty
                && let Some(writer) = writer(cell, slot)
            {
                several = *first.get_or_insert(writer) != writer;
            }
            several || (first.is_some() && rule != Merge::First)
        });
        let Some(first) = first else {
            return Ok(());
        };
        let mut taken = self.take(id, empty, first, several)?;
        let Cells {
            bits: to, writers, ..
        } = taken.cells();
        patch.any_in(id.1, |cell, slot| {
            if bits[slot] != empty
                && let Some(writer) = writer(cell, slot)
            {
                let at = within(cell);
                match writers {
                    // Of two values of one chunk the first stays.
                    Writers::One(_) => to[at] = rule.reduce(to[at], bits[slot]),
                    Writers::Each(writers) => {
                        if to[at] == empty || writer < writers[at] {
                            to[at] = bits[slot];
                            writers[at] = writer;
                        } else if writer == writers[at] {
                            to[at] = rule.reduce(to[at], bits[slot]);
                        }
                    }
                }
            }
            false
        });
        Ok(())
    }

    /// Panics while this thread has the tile of a cell.
    #[cfg(test)]
    pub(super) fn panic_in(&self, cell: lasrust_core::Cell) {
        let tile = Tile {
            row: cell.row / TILE_SIZE,
            col: cell.col / TILE_SIZE,
        };
        let empty = self.layout.bands[0].1.empty();
        let _taken = self.take((0, tile), empty, 0, false);
        panic!("a panic of the test");
    }

    /// A panic of another thread leaves the state whole: nothing in it is
    /// changed in two steps.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'s>(&self, state: MutexGuard<'s, State>) -> MutexGuard<'s, State> {
        let waited = self.changed.wait(state);
        waited.unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes a tile for this thread alone, with its memory, and with a writer
    /// for each cell when one of them is not `writer` or `several` are to come. A
    /// thread has one tile at a time and waits for none meanwhile, so that every
    /// wait here ends.
    fn take(&self, id: Id, empty: u32, writer: Writer, several: bool) -> io::Result<Taken<'_>> {
        let mut state = self.lock();
        loop {
            state.check()?;
            let entry = state.tiles.get(&id);
            // The writer of all cells, and what is in memory.
            let (one, have) = match entry.map(|entry| &entry.held) {
                None => (Some(writer), 0),
                Some(Held::Taken) => {
                    state = self.wait(state);
                    continue;
                }
                Some(Held::Here(cells, _)) => (cells.writers.one(), cells.bytes()),
                Some(Held::Away(one)) => (*one, 0),
            };
            let one = one.filter(|&one| one == writer && !several);
            let more = bytes_of(one) - have;
            if state.used + more <= self.limit {
                state.used += more;
                state.peak = state.peak.max(state.used);
                return self.bring(state, id, empty, writer, one.is_none());
            }
            state = self.put_away(state, id)?;
        }
    }

    /// Brings a tile whose memory is counted.
    fn bring<'s>(
        &'s self,
        mut state: MutexGuard<'s, State>,
        id: Id,
        empty: u32,
        writer: Writer,
        each: bool,
    ) -> io::Result<Taken<'s>> {
        let entry = state.tiles.entry(id).or_insert(Entry {
            at: None,
            held: Held::Away(None),
        });
        let at = entry.at;
        let held = std::mem::take(&mut entry.held);
        if let Held::Here(_, used) = &held {
            state.idle.remove(used);
        }
        drop(state);
        let cells = match (held, at, &self.scratch) {
            (Held::Here(cells, _), ..) => Ok(Arc::unwrap_or_clone(cells)),
            (Held::Away(one), Some(at), Some(file)) => {
                Cells::read(file, at, one).inspect_err(|error| {
                    let mut state = self.lock();
                    state.fail(error);
                    state.used -= bytes_of((!each).then_some(writer));
                    if let Some(entry) = state.tiles.get_mut(&id) {
                        entry.held = Held::Away(one);
                    }
                    self.changed.notify_all();
                })
            }
            // Its first cells.
            _ => Ok(Cells {
                bits: vec![empty; TILE_CELLS],
                writers: Writers::One(writer),
            }),
        };
        let mut cells = cells?;
        if each && let Writers::One(one) = cells.writers {
            cells.writers = Writers::Each(vec![one; TILE_CELLS]);
        }
        Ok(Taken {
            store: self,
            id,
            cells: Some(cells),
        })
    }

    /// Puts the tile that was not used for longest into the scratch file, but not
    /// `not`, or waits until something changes when every other one is taken.
    fn put_away<'s>(
        &'s self,
        mut state: MutexGuard<'s, State>,
        not: Id,
    ) -> io::Result<MutexGuard<'s, State>> {
        let oldest = state.idle.iter().find(|&(_, &id)| id != not);
        let (Some((&used, &id)), Some(file)) = (oldest, &self.scratch) else {
            return Ok(self.wait(state));
        };
        state.idle.remove(&used);
        let end = state.end;
        let entry = state.tiles.entry(id).or_default();
        let Held::Here(cells, _) = std::mem::take(&mut entry.held) else {
            unreachable!("an idle tile is in memory")
        };
        let at = *entry.at.get_or_insert(end);
        if at == end {
            // Room for the writers too, which may come later.
            state.end += self.layout.columns(id.0) * TILE_BYTES;
        }
        drop(state);
        let written = cells.write(file, at);
        let mut state = self.lock();
        match &written {
            Ok(()) => {
                state.used -= cells.bytes();
                let entry = state.tiles.entry(id).or_default();
                entry.held = Held::Away(cells.writers.one());
            }
            Err(error) => {
                state.fail(error);
                state.put_back(id, cells);
            }
        }
        self.changed.notify_all();
        written.map(|()| state)
    }
}

impl State {
    fn put_back(&mut self, id: Id, cells: Arc<Cells>) {
        self.uses += 1;
        let used = self.uses;
        self.idle.insert(used, id);
        self.tiles.entry(id).or_default().held = Held::Here(cells, used);
    }

    fn fail(&mut self, error: &io::Error) {
        let failed = || (error.kind(), error.to_string());
        self.failed.get_or_insert_with(failed);
    }

    /// The error that ended the store.
    fn check(&self) -> io::Result<()> {
        match &self.failed {
            None => Ok(()),
            Some((kind, text)) => Err(io::Error::new(*kind, text.clone())),
        }
    }
}

/// A tile that one thread has. It goes back when this is dropped.
struct Taken<'s> {
    store: &'s Store,
    id: Id,
    /// `None` once it went back.
    cells: Option<Cells>,
}

impl Taken<'_> {
    fn cells(&mut self) -> &mut Cells {
        self.cells.as_mut().unwrap_or_else(|| unreachable!())
    }
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        if let Some(cells) = self.cells.take() {
            let mut state = self.store.lock();
            if std::thread::panicking() {
                state.fail(&io::Error::other("a thread that wrote the raster panicked"));
            }
            state.put_back(self.id, Arc::new(cells));
            self.store.changed.notify_all();
        }
    }
}

/// The cells of the raster, for when the last chunk was merged.
impl ReadTiles for Store {
    fn grid(&self) -> &Grid {
        &self.layout.grid
    }

    fn band_count(&self) -> usize {
        self.layout.bands.len()
    }

    fn band_name(&self, band: usize) -> &str {
        &self.layout.bands[band].0
    }

    fn read_tile(&self, band: usize, tile: Tile, cells: &mut [f32]) -> io::Result<bool> {
        assert_eq!(cells.len(), TILE_CELLS, "the cells of a tile");
        let rule = self.layout.bands[band].1;
        // Refuses a tile outside the grid.
        self.layout.grid.tile_extent(tile);
        let mut state = self.lock();
        let at = loop {
            state.check()?;
            let Some(entry) = state.tiles.get(&(band, tile)) else {
                return Ok(false);
            };
            match (&entry.held, entry.at) {
                (Held::Taken, _) => state = self.wait(state),
                (Held::Here(held, _), _) => {
                    let held = Arc::clone(held);
                    drop(state);
                    let mut any = false;
                    for (to, &bits) in cells.iter_mut().zip(&held.bits) {
                        *to = rule.value(bits);
                        any |= *to != NODATA;
                    }
                    return Ok(any);
                }
                (Held::Away(_), at) => break at,
            }
        };
        drop(state);
        let (Some(at), Some(file)) = (at, &self.scratch) else {
            return Ok(false);
        };
        let (mut any, mut to) = (false, cells.iter_mut());
        let read = each_bits(file, at, |bits| {
            if let Some(to) = to.next() {
                *to = rule.value(bits);
                any |= *to != NODATA;
            }
        });
        read.inspect_err(|error| self.lock().fail(error))?;
        Ok(any)
    }
}
