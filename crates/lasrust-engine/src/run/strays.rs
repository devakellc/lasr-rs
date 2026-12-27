//! The points that lie outside the declared box of their source (DM-24), each
//! counted once, whatever the number of chunks that read it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};

use lasrust_core::{PointCloud, Scaling};
use lasrust_io::las::Region;

use crate::plan::{Chunks, Standing};
use crate::reads::{StoredBox, UnitId};

/// What a run found of the points of a source that its header, or its
/// `ept.json`, does not tell of (DM-24).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Strays {
    /// The points outside the box that it declares, of the units that the run
    /// read: by more than half a step of its scale, since a writer rounds the
    /// box otherwise than the points.
    pub outside: u64,
    /// Those of them that no chunk owns, although the run asks for them
    /// ([`Standing::Lost`]).
    pub lost: u64,
    /// The points that a chunk owns of a source that was read for its buffer
    /// alone, and that lost an attribute which the chunk does not have: the
    /// warning of the plan spoke of the buffer.
    pub stripped: u64,
}

/// The strays among the points of a batch, before it is known whether they were
/// counted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum Found {
    #[default]
    None,
    /// Of a unit that every chunk decodes whole, or of a batch of it.
    Unit { id: UnitId, outside: u64, lost: u64 },
    /// Of a file with an index, of which chunks decode other records, and one that
    /// reads it by file all: the records, and whether they are lost.
    Records(Vec<(u64, bool)>),
}

/// The records of a word of a [`Block`], and of a block.
const BLOCK: u64 = 1 << 16;
/// One bit for each record.
type Block = Box<[u64; (BLOCK / 64) as usize]>;

#[derive(Default)]
struct Counted {
    /// The units and the records that were counted, those with strays alone: a
    /// unit without any adds nothing, however often it is decoded.
    units: HashMap<(usize, UnitId), ()>,
    records: HashMap<(usize, u64), Block>,
    sums: BTreeMap<usize, Strays>,
}

/// The strays of a run.
#[derive(Default)]
pub(super) struct Tally(Mutex<Counted>);

impl Tally {
    fn counted(&self) -> MutexGuard<'_, Counted> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts what was found in a batch of a source, unless it was before.
    pub(super) fn add(&self, source: usize, found: &Found) {
        match found {
            Found::None => {}
            Found::Unit { id, outside, lost } => {
                let mut counted = self.counted();
                if counted.units.insert((source, *id), ()).is_none() {
                    let sums = counted.sums.entry(source).or_default();
                    sums.outside += outside;
                    sums.lost += lost;
                }
            }
            Found::Records(records) => {
                let counted = &mut *self.counted();
                let sums = counted.sums.entry(source).or_default();
                for &(record, lost) in records {
                    let block = counted
                        .records
                        .entry((source, record / BLOCK))
                        .or_insert_with(|| Box::new([0; (BLOCK / 64) as usize]));
                    let word = &mut block[(record % BLOCK / 64) as usize];
                    let bit = 1 << (record % 64);
                    if *word & bit == 0 {
                        *word |= bit;
                        sums.outside += 1;
                        sums.lost += u64::from(lost);
                    }
                }
            }
        }
    }

    /// Counts points that a chunk owns and that lost an attribute.
    pub(super) fn stripped(&self, source: usize, points: u64) {
        if points > 0 {
            self.counted().sums.entry(source).or_default().stripped += points;
        }
    }

    /// The sums, by the places of the sources in the catalog.
    pub(super) fn sums(&self) -> BTreeMap<usize, Strays> {
        self.counted().sums.clone()
    }
}

/// Calls `stray` for each point of a source outside the box that it declares,
/// with its place in the cloud and whether no chunk owns it. `held` is the box
/// of the cloud: mostly it tells that there is none.
pub(super) fn each(
    chunks: &Chunks,
    source: usize,
    cloud: &PointCloud,
    held: &StoredBox,
    mut stray: impl FnMut(usize, bool),
) {
    let [x, y, _] = cloud.schema().coordinates();
    if cloud.is_empty() {
        return;
    }
    let bounds = chunks.sources()[source].bounds;
    let slack = [x, y].map(|scaling: Scaling| scaling.scale().abs() / 2.0);
    let low = [bounds.xmin() - slack[0], bounds.ymin() - slack[1]];
    let high = [bounds.xmax() + slack[0], bounds.ymax() + slack[1]];
    let inside = |at: [f64; 2]| (0..2).all(|i| low[i] <= at[i] && at[i] <= high[i]);
    let [west, south, east, north] = held.edges([x, y]);
    if inside([west, south]) && inside([east, north]) {
        return;
    }
    for (point, (&a, &b)) in cloud.x().iter().zip(cloud.y()).enumerate() {
        let at = [x.coordinate(a), y.coordinate(b)];
        if !inside(at) {
            stray(
                point,
                chunks.standing(source, at[0], at[1]) == Standing::Lost,
            );
        }
    }
}

/// Whether the box of a batch says that a region holds none of its points.
pub(super) fn is_beside(held: &StoredBox, cloud: &PointCloud, region: Option<&Region>) -> bool {
    let [x, y, _] = cloud.schema().coordinates();
    region.is_some_and(|region| !held.may_touch(region, [x, y]))
}
