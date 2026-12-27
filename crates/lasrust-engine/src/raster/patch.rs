//! What a chunk, or a batch of one, gives to the cells of a raster.

use lasrust_core::{Cell, NODATA, TILE_SIZE, Tile};

use super::{Block, Layout};

/// How the values that several chunks give to a cell of a band are merged
/// (DM-32). None depends on the order in which they come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Merge {
    /// The largest: `max` where it streams.
    Max,
    /// The smallest: `min` where it streams.
    Min,
    /// The sum of the numbers of points: `count` where it streams. It is kept as
    /// a whole number, and ends at 4,294,967,295.
    Count,
    /// The value of one chunk, for a metric that does not stream: that of the
    /// better [`Rank`](super::Rank), then that of the chunk that comes first. The
    /// default of a raster comes after every value (D428).
    First,
}

impl Merge {
    /// The bits of a cell that holds nothing.
    pub(super) fn empty(self) -> u32 {
        match self {
            Self::Count => 0,
            _ => NODATA.to_bits(),
        }
    }

    /// The bits of the two together; for [`Self::First`], those of the first
    /// that has a value.
    pub(super) fn reduce(self, a: u32, b: u32) -> u32 {
        if self == Self::Count {
            return a.saturating_add(b);
        }
        if b == self.empty() {
            return a;
        }
        if a == self.empty() {
            return b;
        }
        // By `total_cmp`, which tells the two zeros apart: the same bits in any
        // order.
        let order = f32::from_bits(b).total_cmp(&f32::from_bits(a));
        let takes = match self {
            Self::Max => order.is_gt(),
            Self::Min => order.is_lt(),
            Self::Count | Self::First => false,
        };
        if takes { b } else { a }
    }

    /// The value of a cell.
    pub(super) fn value(self, bits: u32) -> f32 {
        match self {
            Self::Count if bits == 0 => NODATA,
            Self::Count => bits as f32,
            _ => f32::from_bits(bits),
        }
    }
}

/// Values for some cells of a raster, a band after the other, that a chunk made
/// and [`Store::merge`](super::Store::merge) adds to those of the others.
#[derive(Clone, Debug)]
pub struct Patch {
    place: Place,
    bands: Vec<(Merge, Vec<u32>)>,
    /// A bit for each slot that [`has_default`](Self::has_default); empty when none has.
    defaults: Vec<u64>,
}

/// Which cells it has.
#[derive(Clone, Debug)]
enum Place {
    /// Each of a block, row by row.
    Block(Block),
    /// These, tile after tile, each once.
    Cells(Vec<Cell>),
}

/// The order of cells in a patch.
fn order(cell: &Cell) -> (Tile, u32, u32) {
    (tile_of(*cell), cell.row, cell.col)
}

fn tile_of(cell: Cell) -> Tile {
    Tile {
        row: cell.row / TILE_SIZE,
        col: cell.col / TILE_SIZE,
    }
}

impl Patch {
    /// A patch with every cell of a block, such as
    /// [`ChunkCells::block`](super::ChunkCells::block): 4 bytes for each cell
    /// and band.
    ///
    /// # Panics
    ///
    /// When the block has more cells than memory has addresses. A block that is
    /// larger than the memory there is ends the program:
    /// [`bytes_of_block`](Self::bytes_of_block) tells before.
    pub fn of_block(layout: &Layout, block: Block) -> Self {
        let cells = usize::try_from(block.len()).expect("a block of cells fits in memory");
        Self::new(layout, Place::Block(block), cells)
    }

    /// A patch with these cells, in any order and any number of times: for a
    /// batch whose points are few beside the cells around them. 8 bytes for each
    /// cell and 4 for each cell and band.
    pub fn of_cells(layout: &Layout, mut cells: Vec<Cell>) -> Self {
        cells.sort_unstable_by_key(order);
        cells.dedup();
        let count = cells.len();
        Self::new(layout, Place::Cells(cells), count)
    }

    /// Whether it has each cell of this block, and no others.
    pub(super) fn is_block(&self, of: &Block) -> bool {
        matches!(&self.place, Place::Block(block) if block == of)
    }

    /// Those of its cells for which this holds, by their slots; none of a block.
    pub(super) fn which(self, holds: &[bool]) -> Vec<Cell> {
        let Place::Cells(cells) = self.place else {
            return Vec::new();
        };
        let cells = cells.into_iter().zip(holds);
        cells
            .filter_map(|(cell, &holds)| holds.then_some(cell))
            .collect()
    }

    /// The values of each band, in the order of its cells.
    pub(crate) fn into_values(self) -> impl Iterator<Item = Vec<f32>> {
        let of = |(rule, cells): (Merge, Vec<u32>)| {
            // In the same memory.
            cells.into_iter().map(|bits| rule.value(bits)).collect()
        };
        self.bands.into_iter().map(of)
    }

    fn new(layout: &Layout, place: Place, cells: usize) -> Self {
        let rules = layout.bands().iter().map(|(_, merge)| *merge);
        Self {
            place,
            bands: rules.map(|r| (r, vec![r.empty(); cells])).collect(),
            defaults: Vec::new(),
        }
    }

    /// Says that a cell, by its slot, has the default of the raster in every band and no
    /// value of points: that of any other chunk takes its place (D428).
    pub fn set_default(&mut self, slot: usize) {
        let cells = self.bands[0].1.len();
        self.defaults.resize(cells.div_ceil(64), 0);
        self.defaults[slot / 64] |= 1 << (slot % 64);
    }

    /// Whether it was said of a slot.
    #[inline]
    pub(super) fn has_default(&self, slot: usize) -> bool {
        let bits = self.defaults.get(slot / 64);
        bits.is_some_and(|bits| bits >> (slot % 64) & 1 == 1)
    }

    /// The place of a cell in the patch; `None` when it has not the cell.
    #[inline]
    pub fn slot(&self, cell: Cell) -> Option<usize> {
        match &self.place {
            Place::Block(block) => block.contains(cell).then(|| {
                let (row, col) = (cell.row - block.rows.start, cell.col - block.cols.start);
                row as usize * block.cols.len() + col as usize
            }),
            Place::Cells(cells) => cells.binary_search_by_key(&order(&cell), order).ok(),
        }
    }

    /// Gives a value to a cell of a band, by its slot, as the rule of the band
    /// has it: the larger or the smaller one stays, a point is counted whatever
    /// its value, and a value that does not stream takes the place of the one
    /// before. `NODATA` is no value, and for `max` and `min` one that is no
    /// number is none (V156).
    ///
    /// # Panics
    ///
    /// When there is no such band or slot.
    #[inline]
    pub fn add(&mut self, band: usize, slot: usize, value: f32) {
        let (rule, cells) = &mut self.bands[band];
        let cell = &mut cells[slot];
        *cell = match rule {
            Merge::Count => cell.saturating_add(1),
            Merge::First => value.to_bits(),
            Merge::Max | Merge::Min if value.is_nan() => *cell,
            Merge::Max | Merge::Min => rule.reduce(*cell, value.to_bits()),
        };
    }

    /// A patch with every cell of a block and one band, which has these values, row by row:
    /// for a stage that computes each cell itself.
    ///
    /// # Panics
    ///
    /// When the raster has another number of bands than one, or there are not as many
    /// values as cells.
    pub fn of_values(layout: &Layout, block: Block, values: Vec<f32>) -> Self {
        let [(_, rule)] = layout.bands() else {
            panic!("one band");
        };
        assert_eq!(values.len() as u64, block.len(), "a value for each cell");
        // In the same memory.
        let bits = values.into_iter().map(f32::to_bits).collect();
        Self {
            place: Place::Block(block),
            bands: vec![(*rule, bits)],
            defaults: Vec::new(),
        }
    }

    /// Merges another patch of the same cells into this one, for work that was
    /// shared by several threads. Of two values that do not stream the one here
    /// stays.
    ///
    /// # Panics
    ///
    /// When it is of other cells or bands.
    pub fn merge(&mut self, other: &Self) {
        let same = match (&self.place, &other.place) {
            (Place::Block(a), Place::Block(b)) => a == b,
            (Place::Cells(a), Place::Cells(b)) => a == b,
            _ => false,
        };
        assert!(same, "a patch of other cells");
        assert_eq!(
            self.bands.len(),
            other.bands.len(),
            "a patch of other bands"
        );
        self.without_defaults(other);
        for ((rule, to), (other, from)) in self.bands.iter_mut().zip(&other.bands) {
            assert_eq!(rule, other, "a patch of other bands");
            for (to, &from) in to.iter_mut().zip(from) {
                *to = rule.reduce(*to, from);
            }
        }
    }

    /// Patches are put together where rasters stream, which have no default (FX-14).
    fn without_defaults(&self, other: &Self) {
        let has_none = self.defaults.is_empty() && other.defaults.is_empty();
        assert!(has_none, "a default in a part of a chunk");
    }

    /// Merges what another patch of the same bands has into the cells that are here
    /// too, and gives the rest, when there is some.
    ///
    /// # Panics
    ///
    /// When it is of other bands.
    pub fn absorb(&mut self, layout: &Layout, other: &Self) -> Option<Self> {
        assert!(self.rules().eq(other.rules()), "a patch of other bands");
        self.without_defaults(other);
        let (mut slots, mut rest) = (Vec::new(), Vec::new());
        for tile in other.tiles() {
            other.any_in(tile, |cell, from| {
                match self.slot(cell) {
                    Some(to) => slots.push((from, to)),
                    None => rest.push((from, cell)),
                }
                false
            });
            for ((rule, to), (_, of)) in self.bands.iter_mut().zip(&other.bands) {
                for &(from, slot) in &slots {
                    to[slot] = rule.reduce(to[slot], of[from]);
                }
            }
            slots.clear();
        }
        if rest.is_empty() {
            return None;
        }
        let mut left = Self::of_cells(layout, rest.iter().map(|&(_, cell)| cell).collect());
        for &(from, cell) in &rest {
            if let Some(to) = left.slot(cell) {
                for ((_, to_band), (_, of)) in left.bands.iter_mut().zip(&other.bands) {
                    to_band[to] = of[from];
                }
            }
        }
        Some(left)
    }

    /// The memory of a patch [`of_cells`](Self::of_cells) with so many cells, in
    /// bytes.
    pub fn bytes_of_cells(layout: &Layout, cells: u64) -> u64 {
        let cell = size_of::<Cell>() as u64 + 4 * layout.bands().len() as u64;
        cells.saturating_mul(cell)
    }

    /// The memory of a patch [`of_block`](Self::of_block), in bytes, before it is
    /// made.
    pub fn bytes_of_block(layout: &Layout, block: &Block) -> u64 {
        let cell = 4 * layout.bands().len() as u64;
        block.len().saturating_mul(cell)
    }

    /// The memory it takes, in bytes.
    pub fn bytes(&self) -> u64 {
        let cells = match &self.place {
            Place::Block(_) => 0,
            Place::Cells(cells) => cells.len() * size_of::<Cell>(),
        };
        let bands = self.bands.iter().map(|(_, cells)| 4 * cells.len());
        (cells + bands.sum::<usize>() + 8 * self.defaults.len()) as u64
    }

    pub(super) fn rules(&self) -> impl ExactSizeIterator<Item = Merge> + '_ {
        self.bands.iter().map(|(rule, _)| *rule)
    }

    pub(super) fn bits(&self, band: usize) -> &[u32] {
        &self.bands[band].1
    }

    /// The tiles in which it has cells.
    pub(super) fn tiles(&self) -> Vec<Tile> {
        match &self.place {
            Place::Block(block) if block.is_empty() => Vec::new(),
            Place::Block(block) => {
                let along = |from: u32, to: u32| from / TILE_SIZE..=(to - 1) / TILE_SIZE;
                along(block.rows.start, block.rows.end)
                    .flat_map(|row| {
                        let cols = along(block.cols.start, block.cols.end);
                        cols.map(move |col| Tile { row, col })
                    })
                    .collect()
            }
            Place::Cells(cells) => {
                let mut tiles: Vec<Tile> = cells.iter().map(|&cell| tile_of(cell)).collect();
                tiles.dedup();
                tiles
            }
        }
    }

    /// Calls `each` with every cell that it has in a tile and the slot of the
    /// cell, until one answers `true`; whether one did.
    pub(super) fn any_in(&self, tile: Tile, mut each: impl FnMut(Cell, usize) -> bool) -> bool {
        match &self.place {
            Place::Block(block) => {
                let within = |tile: u32, from: u32, to: u32| {
                    let start = tile * TILE_SIZE;
                    start.max(from)..start.saturating_add(TILE_SIZE).min(to)
                };
                let cols = within(tile.col, block.cols.start, block.cols.end);
                within(tile.row, block.rows.start, block.rows.end).any(|row| {
                    let before = (row - block.rows.start) as usize * block.cols.len();
                    cols.clone().any(|col| {
                        let slot = before + (col - block.cols.start) as usize;
                        each(Cell { row, col }, slot)
                    })
                })
            }
            Place::Cells(cells) => {
                let start = cells.partition_point(|&cell| tile_of(cell) < tile);
                let of_tile = cells[start..].iter().take_while(|&&c| tile_of(c) == tile);
                (start..).zip(of_tile).any(|(slot, &cell)| each(cell, slot))
            }
        }
    }
}
