//! What a job does with a unit: its points decoded, those of the chunk picked,
//! marked, converted and filtered (steps 1 to 6 of [the module](super)).

use std::ops::Range;
use std::sync::Arc;

use lasrust_algo::{Mask, removal};
use lasrust_core::flags::BUFFERED;
use lasrust_core::{PointCloud, SourcePlaces};
use lasrust_io::SourceConversion;
use lasrust_io::las::{Selected, Selection};

use super::seen::Glance;
use super::shared::{Claim, Part};
use super::strays::{self, Found};
use super::window::{Indexed, WindowRun};
use super::{Run, of_cloud};
use crate::plan::{Chunk, Owners, Place};
use crate::reads::{Plain, Reader, SharedSource, StoredBox, UnitId};
use crate::runner::Error;

/// The bits of the number of a batch that hold its first record: a file of more
/// records would be of hundreds of terabytes.
const RECORD_BITS: u32 = 44;

/// The number of the batch of a chunk that begins with a record of its source
/// `ordinal`, counted among its sources; of an octree, with a unit. It follows from
/// the data and the plan alone, whatever units are passed over (EN-41).
pub(super) fn number(ordinal: usize, first: u64) -> u64 {
    let first = first.min((1 << RECORD_BITS) - 1);
    ((ordinal as u64) << RECORD_BITS).saturating_add(first)
}

/// A source of a chunk that runs.
pub(super) struct Source<'r, 'c> {
    /// Its place among the sources of the chunk.
    pub(super) ordinal: usize,
    /// Its place in the catalog.
    pub(super) index: usize,
    pub(super) open: SharedSource<'c>,
    pub(super) conversion: &'r SourceConversion,
    pub(super) selection: Selection,
    /// The selection prepared for a file; a tile has its own.
    pub(super) selected: Option<Arc<Selected>>,
    /// That of X and Y alone, for a file in layers of which the chunk needs a part and
    /// that has no index.
    pub(super) plane: Option<Selected>,
    pub(super) indexed: Option<Arc<Indexed>>,
    /// Whether its points keep the X and Y that it gives, once they are converted
    /// ([`ReadPlan::keeps_places`](crate::reads::ReadPlan::keeps_places)).
    pub(super) keeps_places: bool,
    /// What says which chunk owns its points, when they keep that
    /// ([`ReadPlan::keeps_owners`](crate::reads::ReadPlan::keeps_owners)).
    pub(super) owners: Option<Arc<Owners<'r>>>,
    /// Whether it was read for the buffer alone and loses an attribute.
    pub(super) is_stripped: bool,
}

/// Points decoded, as their source has them.
pub(super) struct Raw {
    /// Their records in the file, or in the node or tile, counted from 0.
    pub(super) records: Vec<Range<u64>>,
    pub(super) points: PointCloud,
    /// The box of all of them.
    pub(super) held: StoredBox,
    /// Whether they are all of the batch, and not those alone that an index names.
    pub(super) is_whole: bool,
}

impl Raw {
    pub(super) fn new(records: Vec<Range<u64>>, points: PointCloud) -> Self {
        let held = StoredBox::of(&points);
        Self {
            records,
            points,
            held,
            is_whole: true,
        }
    }

    /// Those of a whole node or tile.
    pub(super) fn whole(points: PointCloud) -> Self {
        let records = 0..points.len() as u64;
        Self::new(vec![records], points)
    }
}

/// What a job read of a unit.
pub(super) enum Read {
    Points(Box<Raw>),
    /// None of its points lies where the chunk needs any: X and Y say so, which this
    /// chunk or another looked at.
    Beside(Glance),
    /// Nothing: a tile that is left out.
    LeftOut,
}

/// What a chunk decoded of a batch, or saw of it.
pub(super) struct DecodedBatch {
    /// How many points it decoded; `None` when all that is known is the box.
    pub(super) points: Option<u64>,
    pub(super) held: StoredBox,
}

/// What a job gives of a batch.
pub(super) struct Taken<T> {
    /// What becomes of its points; `None` without any.
    pub(super) points: Option<T>,
    pub(super) found: Found,
    /// The points that lost an attribute which the plan did not tell of.
    pub(super) stripped: u64,
    /// What this chunk decoded, when no other did.
    pub(super) decoded: Option<DecodedBatch>,
}

impl<T> Taken<T> {
    /// What a batch without points gives.
    pub(super) const NOTHING: Self = Self {
        points: None,
        found: Found::None,
        stripped: 0,
        decoded: None,
    };

    /// What a piece gives of which the chunk needs nothing.
    pub(super) fn beside(Glance { held, found }: Glance) -> Self {
        Self {
            found,
            decoded: Some(DecodedBatch { points: None, held }),
            ..Self::NOTHING
        }
    }
}

/// Which points of a batch a chunk keeps, and as what.
struct Picked {
    mask: Mask,
    /// Empty when all are core points.
    places: Vec<Place>,
}

/// The records of `records`, in order, that the candidates of a chunk hold.
fn of_candidates(records: &[Range<u64>], intervals: &[Range<u64>]) -> Mask {
    let mut left = intervals.iter().peekable();
    let mut numbers = records.iter().cloned().flatten();
    let count: u64 = records.iter().map(|r| r.end.saturating_sub(r.start)).sum();
    // Both are sorted, and the points are asked for in order.
    Mask::from_fn(count as usize, |_| {
        let Some(record) = numbers.next() else {
            return false;
        };
        while left.next_if(|interval| interval.end <= record).is_some() {}
        left.peek().is_some_and(|interval| interval.start <= record)
    })
}

impl<S> Run<'_, '_, S> {
    /// The points of a batch that a chunk keeps: steps 2 and 3. `None` for none.
    fn pick(
        &self,
        chunk: &Chunk,
        source: usize,
        raw: &Raw,
        candidates: Option<&Mask>,
    ) -> Option<Picked> {
        let points = &raw.points;
        let region = chunk.region(source);
        if points.is_empty() || strays::is_beside(&raw.held, points, region.as_ref()) {
            return None;
        }
        let [x, y, _] = points.schema().coordinates();
        let test = chunk.test(source, [x, y]);
        let mut places = Vec::new();
        let mut mask = if test.is_all_core() {
            Mask::all(points.len())
        } else {
            test.places(points.x(), points.y(), &mut places);
            Mask::from_fn(points.len(), |i| places[i] != Place::Dropped)
        };
        if let Some(candidates) = candidates {
            mask.and(candidates);
        }
        if let Some(numbers) = self.filter.by_number(&raw.records) {
            mask.and(&numbers);
        }
        Some(Picked { mask, places })
    }

    /// The strays among the points that a chunk decodes, or would by itself. Those of
    /// a file with an index are told by their records, also for a chunk that reads
    /// all of it: others read some of them.
    pub(super) fn strays(
        &self,
        source: &Source<'_, '_>,
        id: UnitId,
        raw: &Raw,
        candidates: Option<&Mask>,
    ) -> Found {
        let is_plain = |plain: &Plain| plain.lax().is_none();
        let by_unit = match source.open.reader() {
            Reader::Plain(plain) => is_plain(plain),
            _ => true,
        };
        let source = source.index;
        let chunks = self.plan.chunks();
        if by_unit {
            let (mut outside, mut without) = (0, 0);
            strays::each(chunks, source, &raw.points, &raw.held, |_, is_lost| {
                outside += 1;
                without += u64::from(is_lost);
            });
            return if outside == 0 {
                Found::None
            } else {
                // The batches of a unit are counted one by one.
                let id = match (id, raw.records.first()) {
                    (UnitId::Records(..), Some(r)) => UnitId::Records(r.start, r.end),
                    _ => id,
                };
                Found::Unit {
                    id,
                    outside,
                    lost: without,
                }
            };
        }
        // The places in the cloud and the records go up together.
        let mut ranges = raw.records.iter().peekable();
        let mut before = 0;
        let mut records = Vec::new();
        strays::each(chunks, source, &raw.points, &raw.held, |point, is_lost| {
            let point = point as u64;
            while let Some(r) = ranges.next_if(|r| before + (r.end - r.start) <= point) {
                before += r.end - r.start;
            }
            if candidates.is_none_or(|candidates| candidates.contains(point as usize))
                && let Some(range) = ranges.peek()
            {
                records.push((range.start + point - before, is_lost));
            }
        });
        if records.is_empty() {
            Found::None
        } else {
            Found::Records(records)
        }
    }

    /// The part of a chunk in points that others need too.
    fn part(
        &self,
        chunk: &Chunk,
        source: usize,
        raw: &Raw,
        found: (Found, Option<Mask>),
    ) -> Result<Part, Error> {
        let (found, candidates) = found;
        let points = match self.pick(chunk, source, raw, candidates.as_ref()) {
            Some(Picked { mask, places }) => {
                let mut points = removal::picked(&raw.points, &mask).map_err(of_cloud)?;
                if !places.is_empty() {
                    let kept = points.flags_mut().iter_mut().zip(mask.iter());
                    for (flags, _) in kept.filter(|&(_, p)| places[p] == Place::Buffer) {
                        *flags |= BUFFERED;
                    }
                }
                points
            }
            None => PointCloud::new(raw.points.schema().clone(), 0),
        };
        Ok(Part {
            first: raw.records.first().map_or(0, |r| r.start),
            points,
            found,
        })
    }

    /// What says which points of a batch are candidates of a chunk, when its source
    /// has an index, once they were found where that says (IO-48).
    fn candidates(
        source: &Source<'_, '_>,
        indexed: Option<&Indexed>,
        raw: &Raw,
    ) -> Result<Option<Mask>, Error> {
        let (Some(indexed), Reader::Plain(plain)) = (indexed, source.open.reader()) else {
            return Ok(None);
        };
        let file = plain.file();
        file.check_candidates(&raw.records, &raw.points, &indexed.candidates)?;
        let intervals = indexed.candidates.intervals();
        Ok(Some(of_candidates(&raw.records, intervals)))
    }

    /// Lets the points of the other chunks that need a batch wait for them.
    pub(super) fn share(
        &self,
        window: &WindowRun,
        claim: &Claim<'_>,
        source: &Source<'_, '_>,
        id: UnitId,
        raw: &Raw,
    ) {
        for place in claim.others() {
            let other = window.other(self.plan, place);
            let Some(other) = other.filter(|_| claim.has_room(place)) else {
                claim.refuse(place);
                continue;
            };
            let indexed = other.indexed(&source.open, source.index);
            // An error of its own is the other's to find.
            let Ok(candidates) = Self::candidates(source, indexed.as_deref(), raw) else {
                claim.refuse(place);
                continue;
            };
            let found = self.strays(source, id, raw, candidates.as_ref());
            let part = self.part(&other.chunk, source.index, raw, (found, candidates));
            let Ok(part) = part else {
                claim.refuse(place);
                continue;
            };
            if !part.points.is_empty() || part.found != Found::None {
                claim.put(place, part);
            }
        }
        claim.is_done();
    }

    /// The part of the chunk that decoded the points.
    pub(super) fn own_part(
        &self,
        chunk: &Chunk,
        source: &Source<'_, '_>,
        id: UnitId,
        mut raw: Raw,
    ) -> Result<Part, Error> {
        let candidates = Self::candidates(source, source.indexed.as_deref(), &raw)?;
        let found = self.strays(source, id, &raw, candidates.as_ref());
        match self.pick(chunk, source.index, &raw, candidates.as_ref()) {
            Some(Picked { mask, places }) => {
                if !places.is_empty() {
                    let flags = raw.points.flags_mut().iter_mut().zip(&places);
                    for (flags, _) in flags.filter(|&(_, &place)| place == Place::Buffer) {
                        *flags |= BUFFERED;
                    }
                }
                keep(&mut raw.points, &mask)?;
            }
            None => raw.points = PointCloud::new(raw.points.schema().clone(), 0),
        }
        Ok(Part {
            first: raw.records.first().map_or(0, |r| r.start),
            points: raw.points,
            found,
        })
    }

    /// The points of a part as those of the chunk: steps 5 and 6. The number says
    /// how many of them lost an attribute that no warning told of.
    pub(super) fn converted(
        &self,
        source: &Source<'_, '_>,
        points: PointCloud,
    ) -> Result<(PointCloud, u64), Error> {
        let stripped = if source.is_stripped {
            points.flags().iter().filter(|&f| f & BUFFERED == 0).count() as u64
        } else {
            0
        };
        let places = source.keeps_places.then(|| {
            let [x, y, _] = points.schema().coordinates();
            SourcePlaces::new(points.x().to_vec(), points.y().to_vec(), [x, y])
        });
        let owners = source.owners.as_ref().map(|owners| {
            let [x, y, _] = points.schema().coordinates();
            let all = points.flags().iter().zip(points.x().iter().zip(points.y()));
            let whose = all.map(|(flags, (&at_x, &at_y))| {
                let [x, y] = [x.coordinate(at_x), y.coordinate(at_y)];
                match flags & BUFFERED {
                    0 => owners.of_core(source.index, x, y),
                    _ => owners.whose(source.index, x, y),
                }
            });
            whose.collect()
        });
        let mut points = source.conversion.convert(points)?;
        points.set_source_places(places);
        points.set_owners(owners);
        if !self.filter.is_empty() {
            let mask = self.filter.evaluate_picked(&points);
            keep(&mut points, &mask)?;
        }
        Ok((points, stripped))
    }
}

/// Keeps the points of a mask, and no others.
pub(super) fn keep(points: &mut PointCloud, mask: &Mask) -> Result<(), Error> {
    let count = mask.count();
    if count == points.len() {
        return Ok(());
    }
    if count == 0 {
        *points = PointCloud::new(points.schema().clone(), 0);
        return Ok(());
    }
    let others = Mask::from_fn(points.len(), |point| !mask.contains(point));
    removal::mark_removed(points, &others);
    removal::compact(points).map_err(of_cloud)?;
    Ok(())
}
